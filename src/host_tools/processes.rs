//! What runs on the host. Command lines can hold passwords: never log them.

use std::cmp::Reverse;
use std::collections::HashMap;

use flint_core::remote_command::CommandOutput;

use super::{carries_the_connection, clean_text, host_message, next_word, ToolError};
use crate::i18n::tr;
use crate::shell::shell_quote;
use crate::{key, trf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessSource {
    Linux,
    MacOs,
}

/// busybox `ps` knows neither `-e` nor a column width. The `stat` files come
/// last: a process name may hold a newline, so nothing after them is safe.
const LINUX_SCRIPT: &str = "getconf CLK_TCK 2>/dev/null || echo 100
getconf PAGESIZE 2>/dev/null || echo 4096
echo $$
{ ps -eww -o pid= -o user:32= -o args= 2>/dev/null || ps -o pid,user,args 2>/dev/null
} | cut -c1-700
echo @stat
cat /proc/uptime /proc/[0-9]*/stat 2>/dev/null
exit 0";

const MACOS_SCRIPT: &str = "echo $$
ps -axww -o pid= -o ppid= -o user= -o pcpu= -o rss= -o lstart= -o command= | cut -c1-700
echo @names
ps -axo pid= -o comm=";

impl ProcessSource {
    pub fn list_script(self) -> &'static str {
        match self {
            Self::Linux => LINUX_SCRIPT,
            Self::MacOs => MACOS_SCRIPT,
        }
    }
}

/// A number is given to a new process once the old one has ended, so the
/// start time belongs to it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProcessId {
    pub pid: u32,
    started: StartTime,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum StartTime {
    /// Linux: clock ticks since the host started.
    Ticks(u64),
    /// macOS: a date, as five words with one space between.
    Date(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub id: ProcessId,
    parent: u32,
    /// Empty when the host has no `ps`, like the command.
    pub user: String,
    pub name: String,
    /// The system's own name for it, which the program cannot dress up as easily.
    system_name: String,
    pub command: String,
    /// What it uses now, in percent of one core. `None` until it is known.
    pub cpu: Option<u32>,
    /// In bytes.
    pub memory: u64,
    /// Processor time since it started, in clock ticks.
    ticks: u64,
}

impl Process {
    /// Pid 1 keeps the host up.
    pub fn can_be_ended(&self) -> bool {
        self.id.pid > 1
    }

    pub fn carries_the_connection(&self) -> bool {
        [&self.name, &self.system_name]
            .iter()
            .any(|name| carries_the_connection(name))
    }

    pub fn details(&self) -> String {
        let pid = self.id.pid.to_string();
        [self.user.as_str(), &pid, &self.command]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" \u{b7} ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Terminate,
    Kill,
}

impl Signal {
    pub fn label(self) -> &'static str {
        match self {
            Self::Terminate => tr("Terminate"),
            Self::Kill => tr("Force stop"),
        }
    }

    pub fn question(self, name: &str) -> String {
        match self {
            Self::Terminate => trf!("Terminate {name}?", name = name),
            Self::Kill => trf!("Force stop {name}?", name = name),
        }
    }

    pub fn command(self, id: &ProcessId) -> String {
        let name = match self {
            Self::Terminate => "TERM",
            Self::Kill => "KILL",
        };
        format!("kill -{name} {}", id.pid)
    }
}

/// What the script below says; `host_message` translates it on the way back.
const ENDED: &str = key!("This process has already ended.");

/// Fails unless `id` is still the process the user saw.
pub fn check_script(id: &ProcessId) -> String {
    let pid = id.pid;
    let (read, started) = match &id.started {
        StartTime::Ticks(ticks) => (
            format!("stat=$(cat /proc/{pid}/stat 2>/dev/null)\nset -- ${{stat##*\")\"}}\nset -- \"${{20}}\""),
            ticks.to_string(),
        ),
        StartTime::Date(date) => (format!("set -- $(ps -o lstart= -p {pid})"), date.clone()),
    };
    format!(
        "{read}\n[ \"$*\" = {} ] || {{ echo '{ENDED}' >&2; exit 1; }}\n",
        shell_quote(&started)
    )
}

/// Checks and sends the signal in one go.
pub fn signal_script(id: &ProcessId, command: &str) -> String {
    format!("{}{command}", check_script(id))
}

pub fn is_refused(output: &CommandOutput) -> bool {
    !output.is_success() && output.stderr.to_lowercase().contains("not permitted")
}

/// The host's own clock at the time of a reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    uptime: f64,
    ticks_per_second: f64,
}

#[derive(Debug)]
pub struct Snapshot {
    pub processes: Vec<Process>,
    /// `None` when the host measured the processor use itself.
    pub clock: Option<Clock>,
}

pub fn read_processes(
    source: ProcessSource,
    output: &CommandOutput,
) -> Result<Snapshot, ToolError> {
    let snapshot = match source {
        ProcessSource::Linux => parse_linux(&output.stdout),
        ProcessSource::MacOs => parse_macos(&output.stdout),
    };
    // A cut list has no exit code.
    snapshot
        .filter(|_| output.is_success() || output.is_truncated)
        .ok_or_else(|| {
            ToolError::new(
                tr("The processes of this host could not be read."),
                (!output.is_success()).then(|| host_message(output)),
            )
        })
}

/// Longer ago than this, the difference is not what a process uses now.
const LONGEST_GAP: f64 = 15.0;
/// The clock counts in hundredths, so a shorter time gives wild numbers.
const SHORTEST_GAP: f64 = 0.5;

/// Works out the processor use from the reading before. Gives `false` when
/// that one is of no use and another is needed soon.
pub fn measure(snapshot: &mut Snapshot, before: Option<(&[Process], Clock)>) -> bool {
    let Some(clock) = snapshot.clock else {
        return true;
    };
    let Some((before, previous)) = before else {
        return false;
    };
    let elapsed = clock.uptime - previous.uptime;
    if !(0.0..=LONGEST_GAP).contains(&elapsed) {
        return false;
    }
    let before: HashMap<&ProcessId, &Process> = before
        .iter()
        .map(|process| (&process.id, process))
        .collect();
    for process in &mut snapshot.processes {
        let Some(old) = before.get(&process.id) else {
            continue;
        };
        process.cpu = if elapsed < SHORTEST_GAP {
            old.cpu
        } else {
            let ticks = process.ticks.saturating_sub(old.ticks) as f64;
            Some((ticks / clock.ticks_per_second / elapsed * 100.0).round() as u32)
        };
    }
    let mut processes = snapshot.processes.iter();
    elapsed >= SHORTEST_GAP || processes.any(|process| process.cpu.is_some())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessOrder {
    Cpu,
    Memory,
}

/// The most first, and equal ones by number, so rows do not jump about.
pub fn sort(processes: &mut [&Process], order: ProcessOrder) {
    processes.sort_by_key(|process| {
        let amount = match order {
            ProcessOrder::Cpu => process.cpu.map(u64::from),
            ProcessOrder::Memory => Some(process.memory),
        };
        (Reverse(amount), process.id.pid)
    });
}

const TEXT_LEN: usize = 300;

/// A cut text says so: a command can be copied and run again.
fn short_text(text: &str) -> String {
    let text = clean_text(text.trim());
    match text.char_indices().nth(TEXT_LEN) {
        Some((end, _)) => format!("{}\u{2026}", &text[..end]),
        None => text,
    }
}

/// The file name of the program, or `system_name` when it does not say.
fn program_name(command: &str, system_name: &str) -> String {
    let program = command.split_whitespace().next().unwrap_or_default();
    let name = base_name(program);
    // `ps` puts the name in brackets when there is no command line.
    if name.is_empty() || program.starts_with('[') {
        return system_name.to_string();
    }
    name.to_string()
}

/// A login shell is "-bash", and some programs call themselves "nginx: worker".
fn base_name(program: &str) -> &str {
    let name = program.rsplit('/').next().unwrap_or_default();
    name.trim_start_matches('-').trim_end_matches(':')
}

/// Far longer than any real one, so a broken one is given up.
const LONGEST_RECORD: usize = 2000;

fn parse_linux(output: &str) -> Option<Snapshot> {
    let (head, stats) = output.split_once("\n@stat\n")?;
    let mut head = head.lines();
    let ticks_per_second: f64 = head.next()?.trim().parse().ok()?;
    let page_size: u64 = head.next()?.trim().parse().ok()?;
    let own_pid: u32 = head.next()?.trim().parse().ok()?;
    let commands: HashMap<u32, (&str, &str)> = head.filter_map(parse_command).collect();
    let (uptime, stats) = stats.split_once('\n')?;
    let mut uptime = uptime.split(' ').map(str::parse::<f64>);
    let (Ok(uptime), Ok(_idle)) = (uptime.next()?, uptime.next()?) else {
        return None;
    };

    let mut processes = Vec::new();
    let mut record = String::new();
    for line in stats.lines() {
        record.push_str(line);
        // A name with a newline goes on in the next line.
        match parse_stat(&record, page_size) {
            Some(process) => processes.push(process),
            None if record.len() < LONGEST_RECORD => {
                record.push('\n');
                continue;
            }
            None => {}
        }
        record.clear();
    }
    // In a container pid 2 can be any program.
    let has_kernel = processes
        .iter()
        .any(|process| process.id.pid == 2 && process.system_name == "kthreadd");
    processes.retain(|process| {
        let is_kernel = has_kernel && (process.id.pid == 2 || process.parent == 2);
        !is_kernel && !is_own(process, own_pid)
    });
    for process in &mut processes {
        let Some((user, command)) = commands.get(&process.id.pid) else {
            continue;
        };
        process.user = short_text(user);
        process.command = short_text(command);
        process.name = program_name(&process.command, &process.system_name);
    }
    Some(Snapshot {
        processes,
        clock: Some(Clock {
            uptime,
            ticks_per_second,
        }),
    })
}

/// The script that reads the list, and the programs it runs.
fn is_own(process: &Process, own_pid: u32) -> bool {
    process.id.pid == own_pid || process.parent == own_pid
}

/// "PID USER COMMAND LINE". The title line of busybox has no number.
fn parse_command(line: &str) -> Option<(u32, (&str, &str))> {
    let (pid, rest) = next_word(line)?;
    let (user, command) = next_word(rest)?;
    Some((pid.parse().ok()?, (user, command)))
}

/// "PID (NAME) STATE PPID ...", where the name may hold anything.
fn parse_stat(record: &str, page_size: u64) -> Option<Process> {
    let (pid, rest) = record.split_once(" (")?;
    let (name, fields) = rest.rsplit_once(')')?;
    let fields: Vec<&str> = fields.split_whitespace().collect();
    // The numbers in proc(5) count from 1, and the state is the third.
    let number = |field: usize| -> Option<u64> { fields.get(field - 3)?.parse().ok() };
    let system_name = short_text(name);
    Some(Process {
        id: ProcessId {
            pid: pid.trim().parse().ok()?,
            started: StartTime::Ticks(number(22)?),
        },
        parent: number(4)? as u32,
        user: String::new(),
        name: system_name.clone(),
        system_name,
        command: String::new(),
        cpu: None,
        memory: number(24).unwrap_or(0).saturating_mul(page_size),
        ticks: number(14)?.saturating_add(number(15)?),
    })
}

fn parse_macos(output: &str) -> Option<Snapshot> {
    let (listed, names) = output.split_once("\n@names\n")?;
    let (own_pid, listed) = listed.split_once('\n')?;
    let own_pid: u32 = own_pid.trim().parse().ok()?;
    let names: HashMap<u32, &str> = names
        .lines()
        .filter_map(|line| {
            let (pid, name) = next_word(line)?;
            Some((pid.parse().ok()?, base_name(name.trim())))
        })
        .collect();
    let mut processes: Vec<Process> = listed.lines().filter_map(parse_macos_line).collect();
    processes.retain(|process| !is_own(process, own_pid));
    for process in &mut processes {
        if let Some(name) = names.get(&process.id.pid).filter(|name| !name.is_empty()) {
            process.system_name = short_text(name);
        }
        // Paths hold spaces here, so the first word is not always the program.
        process.name = process.system_name.clone();
    }
    Some(Snapshot {
        processes,
        clock: None,
    })
}

/// "PID PPID USER %CPU RSS LSTART COMMAND LINE". The start is five words.
fn parse_macos_line(line: &str) -> Option<Process> {
    let (pid, rest) = next_word(line)?;
    let (parent, rest) = next_word(rest)?;
    let (user, rest) = next_word(rest)?;
    let (cpu, rest) = next_word(rest)?;
    let (kilobytes, mut rest) = next_word(rest)?;
    let mut date = Vec::new();
    for _ in 0..5 {
        let (word, after) = next_word(rest)?;
        date.push(word);
        rest = after;
    }
    let command = short_text(rest);
    Some(Process {
        id: ProcessId {
            pid: pid.parse().ok()?,
            started: StartTime::Date(date.join(" ")),
        },
        parent: parent.parse().ok()?,
        user: short_text(user),
        name: String::new(),
        system_name: program_name(&command, ""),
        command,
        cpu: Some(cpu.parse::<f64>().ok()?.round() as u32),
        memory: kilobytes.parse::<u64>().ok()?.saturating_mul(1024),
        ticks: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str) -> CommandOutput {
        CommandOutput {
            stdout: stdout.to_string(),
            exit_code: Some(0),
            ..CommandOutput::default()
        }
    }

    fn stat(pid: u32, name: &str, parent: u32, ticks: u64, started: u64) -> String {
        format!(
            "{pid} ({name}) S {parent} 1 1 0 -1 4194304 58 0 0 0 {ticks} 1 0 0 20 0 1 0 \
             {started} 1728512 210 18446744073709551615 0 0 0\n"
        )
    }

    fn linux(uptime: &str, commands: &str, stats: &[String]) -> Snapshot {
        let text = format!(
            "100\n4096\n900\n{commands}@stat\n{uptime} 601916.64\n{}",
            stats.concat()
        );
        read_processes(ProcessSource::Linux, &output(&text)).unwrap()
    }

    fn names(processes: &[Process]) -> Vec<&str> {
        processes.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn linux_processes_are_read_with_any_name() {
        let commands = "    PID USER     COMMAND\n\
            \x20     1 root                             /usr/lib/systemd/systemd --system  deserialize\n\
            \x20     7 www-data                         nginx: worker process\n\
            \x20    12 mouse                            -bash\n\
            \x20    20 root                             [migration/0]\n";
        let snapshot = linux(
            "60610.51",
            commands,
            &[
                stat(1, "systemd", 0, 500, 3),
                stat(2, "kthreadd", 0, 0, 3),
                stat(3, "kworker/0:0", 2, 0, 3),
                stat(7, "nginx", 1, 5, 40),
                stat(9, "a b)\nc 1", 1, 5, 41),
                stat(10, ") S 1 (x", 1, 5, 41),
                stat(12, "bash", 1, 5, 42),
                stat(20, "zombie", 1, 5, 42),
                stat(900, "sh", 1, 0, 50),
                stat(901, "cat", 900, 0, 50),
            ],
        );
        let rows = &snapshot.processes;
        assert_eq!(
            names(rows),
            ["systemd", "nginx", "a b)c 1", ") S 1 (x", "bash", "zombie"]
        );
        assert_eq!(
            rows[0].details(),
            "root \u{b7} 1 \u{b7} /usr/lib/systemd/systemd --system  deserialize"
        );
        assert_eq!(rows[0].memory, 210 * 4096);
        assert_eq!(rows[0].ticks, 501);
        assert_eq!(rows[2].id.started, StartTime::Ticks(41));
        assert_eq!(rows[2].details(), "9");
        assert!(rows.iter().all(|process| process.cpu.is_none()));
        assert!(!rows[0].can_be_ended() && rows[1].can_be_ended());
    }

    #[test]
    fn pid_2_of_a_container_is_an_ordinary_process() {
        let stats = [stat(2, "node", 1, 5, 40), stat(8, "worker", 2, 5, 40)];
        let snapshot = linux("10.00", "", &stats);
        assert_eq!(names(&snapshot.processes), ["node", "worker"]);
    }

    #[test]
    fn a_foreign_answer_is_an_error() {
        for text in ["", "100\n4096\n1\n", "100\n4096\n1\n@stat\n1 (sh) S 0\n"] {
            assert!(read_processes(ProcessSource::Linux, &output(text)).is_err());
        }
    }

    #[test]
    fn macos_processes_are_read() {
        let text = "500\n    1     0 root               0.0  16208 Fri Dec 11 23:55:28 2026     /sbin/launchd\n\
            \x20 352     1 _windowserver     12.6  16880 Fri Dec  4 23:55:57 2026     /Applications/Google Chrome.app/Contents/MacOS/Google Chrome --a\n\
            \x20 501   500 mouse              0.0    800 Fri Dec 11 23:55:57 2026     ps -axww\n\
            @names\n    1 /sbin/launchd\n  352 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n";
        let mut snapshot = read_processes(ProcessSource::MacOs, &output(text)).unwrap();
        assert_eq!(names(&snapshot.processes), ["launchd", "Google Chrome"]);
        let chrome = &snapshot.processes[1];
        assert_eq!(chrome.cpu, Some(13));
        assert_eq!(chrome.memory, 16880 * 1024);
        assert_eq!(
            chrome.id.started,
            StartTime::Date("Fri Dec 4 23:55:57 2026".to_string())
        );
        assert!(measure(&mut snapshot, None));
    }

    #[test]
    fn cpu_is_what_was_used_between_two_readings() {
        let first = linux(
            "100.00",
            "",
            &[
                stat(5, "busy", 1, 1000, 40),
                stat(6, "reused", 1, 9000, 40),
                stat(7, "backwards", 1, 50, 40),
            ],
        );
        let second = || {
            linux(
                "102.00",
                "",
                &[
                    stat(5, "busy", 1, 1300, 40),
                    stat(6, "reused", 1, 9100, 9999),
                    stat(7, "backwards", 1, 40, 40),
                    stat(8, "new", 1, 70, 10100),
                ],
            )
        };
        let mut snapshot = second();
        assert!(!measure(&mut snapshot, None));
        let clock = first.clock.unwrap();
        assert!(measure(&mut snapshot, Some((&first.processes, clock))));
        let cpu: Vec<_> = snapshot.processes.iter().map(|p| p.cpu).collect();
        assert_eq!(cpu, [Some(150), None, Some(0), None]);

        // The tool was off screen for long, or the host started again.
        for uptime in [60.0, 500.0] {
            let clock = Clock { uptime, ..clock };
            let mut snapshot = second();
            assert!(!measure(&mut snapshot, Some((&first.processes, clock))));
            assert!(snapshot.processes.iter().all(|p| p.cpu.is_none()));
        }
        // A host that shows only the script itself is not asked every second.
        let mut empty = linux("102.00", "", &[]);
        assert!(measure(&mut empty, Some((&[], clock))));
        // Too soon for a new number, so the old one stays.
        let clock = Clock {
            uptime: 101.9,
            ..clock
        };
        let mut again = second();
        assert!(measure(&mut again, Some((&snapshot.processes, clock))));
        assert_eq!(again.processes[0].cpu, Some(150));
    }

    #[test]
    fn equal_rows_keep_their_order() {
        let mut stats: Vec<String> = [9, 3, 7, 5].map(|pid| stat(pid, "x", 1, 0, 1)).into();
        let pids = |rows: &[&Process]| rows.iter().map(|p| p.id.pid).collect::<Vec<_>>();
        for _ in 0..2 {
            let mut rows = linux("1.00", "", &stats).processes;
            for row in &mut rows {
                (row.cpu, row.memory) = match row.id.pid {
                    7 => (Some(4), 1),
                    9 => (None, 80),
                    _ => (Some(0), 1),
                };
            }
            let mut rows: Vec<&Process> = rows.iter().collect();
            sort(&mut rows, ProcessOrder::Cpu);
            assert_eq!(pids(&rows), [7, 3, 5, 9]);
            sort(&mut rows, ProcessOrder::Memory);
            assert_eq!(pids(&rows), [9, 3, 5, 7]);
            stats.reverse();
        }
    }

    #[test]
    fn a_command_line_is_cleaned_and_cut() {
        let long = format!("/bin/x \u{1b}[31m{}", "y".repeat(5000));
        let commands = format!("5 root {long}\n");
        let rows = linux("1.00", &commands, &[stat(5, "x", 1, 0, 1)]).processes;
        assert_eq!(rows[0].command.chars().count(), TEXT_LEN + 1);
        assert!(rows[0].command.ends_with('\u{2026}'));
        assert!(rows[0].command.starts_with("/bin/x [31my"));
    }

    #[test]
    fn a_process_that_carries_the_connection_is_known() {
        let commands = "5 root sshd: mouse [priv]\n6 root my-own-title\n7 root vim sshd\n8 root /usr/sbin/tailscaled --port 1\n";
        let stats = [
            stat(5, "sshd", 1, 0, 1),
            stat(6, "sshd-session", 1, 0, 1),
            stat(7, "vim", 1, 0, 1),
            stat(8, "tailscaled", 1, 0, 1),
        ];
        let rows = linux("1.00", commands, &stats).processes;
        let risky: Vec<_> = rows.iter().map(Process::carries_the_connection).collect();
        assert_eq!(risky, [true, true, false, true]);
    }

    #[test]
    fn only_a_refused_signal_is_tried_with_sudo() {
        let refused = |stderr: &str| {
            is_refused(&CommandOutput {
                stderr: stderr.to_string(),
                exit_code: Some(1),
                ..CommandOutput::default()
            })
        };
        assert!(refused("sh: 1: kill: Operation not permitted"));
        assert!(refused("sh: can't kill pid 1: Operation not permitted"));
        assert!(!refused("This process has already ended."));
        assert!(!refused("sh: kill: (99) - No such process"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn run(script: &str) -> CommandOutput {
        let output = std::process::Command::new("sh")
            .args(["-c", script])
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        CommandOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code().map(|code| code as u32),
            is_truncated: false,
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn only_the_process_that_was_listed_gets_the_signal() {
        let source = match cfg!(target_os = "macos") {
            true => ProcessSource::MacOs,
            false => ProcessSource::Linux,
        };
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let snapshot = read_processes(source, &run(source.list_script())).unwrap();
        let listed = snapshot
            .processes
            .into_iter()
            .find(|process| process.id.pid == child.id())
            .unwrap();
        assert_eq!(listed.name, "sleep");
        assert_eq!(listed.command, "sleep 60");

        let command = Signal::Terminate.command(&listed.id);
        let earlier = ProcessId {
            started: match source {
                ProcessSource::Linux => StartTime::Ticks(1),
                ProcessSource::MacOs => StartTime::Date("Fri Dec 11 23:55:28 2020".to_string()),
            },
            ..listed.id.clone()
        };
        let answer = run(&signal_script(&earlier, &command));
        assert!(!answer.is_success());
        assert_eq!(host_message(&answer), "This process has already ended.");
        assert!(run(&check_script(&listed.id)).is_success());
        assert!(child.try_wait().unwrap().is_none());

        assert!(run(&signal_script(&listed.id, &command)).is_success());
        use std::os::unix::process::ExitStatusExt as _;
        assert_eq!(child.wait().unwrap().signal(), Some(15));
        assert!(!run(&check_script(&listed.id)).is_success());
    }
}
