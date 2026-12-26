//! What the Tools tab of the server panel runs on a host, and the parsing of
//! what it prints. Names in the output are other people's text and for display
//! only. Just checked ids go into a command: a container's hex id, a process's
//! number, and a unit name of plain characters, which is quoted as well.

pub mod containers;
pub mod ports;
pub mod processes;
pub mod services;
pub mod tmux;

use crate::core_errors::tr_error;
use crate::i18n::{tr, tr_known};
use crate::trf;
use containers::Engine;
use flint_core::remote_command::{CommandError, CommandOutput};
pub use flint_core::term_emulator::clean_text;
use processes::ProcessSource;

/// Names the programs that exist, one per line.
pub const PROBE_SCRIPT: &str = r#"for program in docker podman tmux ss netstat lsof; do
command -v $program >/dev/null 2>&1 && echo $program
done
[ -r /proc/net/tcp ] && echo proc
command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] && echo systemd
command -v journalctl >/dev/null 2>&1 && echo journal
case $(uname) in
Linux) [ -r /proc/self/stat ] && echo processes-linux ;;
Darwin) echo processes-macos ;;
esac
echo end"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Docker,
    Services,
    Processes,
    Ports,
    Tmux,
}

/// The tools this host has something for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Programs {
    pub engine: Option<Engine>,
    /// The host was started with systemd; a container only has its programs.
    pub has_systemd: bool,
    pub has_journal: bool,
    pub process_source: Option<ProcessSource>,
    pub has_ports: bool,
    pub has_tmux: bool,
}

impl Programs {
    pub fn tools(self) -> Vec<Tool> {
        [
            (self.engine.is_some(), Tool::Docker),
            (self.has_systemd, Tool::Services),
            (self.process_source.is_some(), Tool::Processes),
            (self.has_ports, Tool::Ports),
            (self.has_tmux, Tool::Tmux),
        ]
        .into_iter()
        .filter_map(|(is_there, tool)| is_there.then_some(tool))
        .collect()
    }
}

pub fn parse_programs(output: &str) -> Programs {
    let has = |name: &str| output.lines().any(|line| line.trim() == name);
    let engine = if has("docker") {
        Some(Engine::Docker)
    } else {
        has("podman").then_some(Engine::Podman)
    };
    let process_source = if has("processes-linux") {
        Some(ProcessSource::Linux)
    } else {
        has("processes-macos").then_some(ProcessSource::MacOs)
    };
    Programs {
        engine,
        has_systemd: has("systemd"),
        has_journal: has("journal"),
        process_source,
        has_ports: ["ss", "netstat", "lsof", "proc"].into_iter().any(has),
        has_tmux: has("tmux"),
    }
}

/// Why a tool shows no list: what happened, and the host's own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolError {
    pub title: String,
    pub detail: Option<String>,
    /// Trying again by itself would only fill the host's log with failed logins.
    pub is_permission: bool,
}

impl ToolError {
    pub fn new(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            title: title.into(),
            detail,
            is_permission: false,
        }
    }
}

impl From<CommandError> for ToolError {
    fn from(error: CommandError) -> Self {
        match error {
            CommandError::Closed => Self::new(tr("The connection is closed."), None),
            CommandError::TimedOut => Self::new(tr("The host did not answer in time."), None),
            CommandError::Refused(reason) => Self::new(
                tr("The host refused to run a command."),
                Some(clean_text(&tr_error(reason))),
            ),
        }
    }
}

/// The next word, and all that follows it.
fn next_word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    (end > 0).then(|| text.split_at(end))
}

/// `-n` never asks for a password: it works at once or fails.
pub fn with_sudo(command: &str) -> String {
    format!("sudo -n {command}")
}

pub fn is_sudo_refused(output: &CommandOutput) -> bool {
    let said = output.stderr.to_lowercase();
    said.lines()
        // The first is a warning, after which sudo runs the command. The second names a program.
        .filter(|line| !line.contains("unable to resolve host") && !line.contains("not found"))
        .any(|line| {
            ["sudo:", "sudoers", "is not allowed to"]
                .iter()
                .any(|part| line.contains(part))
        })
}

pub fn is_sudo_missing(output: &CommandOutput) -> bool {
    [
        "sudo: not found",
        "sudo: command not found",
        "command not found: sudo",
    ]
    .iter()
    .any(|part| output.stderr.contains(part))
}

/// Units and programs that a connection goes through: without one the user may not get back in.
const CONNECTION_PROGRAMS: [&str; 40] = [
    "NetworkManager",
    "cloudflared",
    "connman",
    "connmand",
    "dbus",
    "dbus-broker",
    "dbus-daemon",
    "dhclient",
    "dhcpcd",
    "dropbear",
    "firewalld",
    "ifup",
    "ip6tables",
    "ipsec",
    "iptables",
    "iwd",
    "netbird",
    "netfilter-persistent",
    "network",
    "networking",
    "nftables",
    "openvpn",
    "openvpn-client",
    "openvpn-server",
    "ssh",
    "sshd",
    "sshd-auth",
    "sshd-session",
    "strongswan",
    "strongswan-starter",
    "systemd-logind",
    "systemd-networkd",
    "systemd-resolved",
    "tailscaled",
    "ufw",
    "wg-quick",
    "wicked",
    "wickedd",
    "wpa_supplicant",
    "zerotier-one",
];

pub fn carries_the_connection(program: &str) -> bool {
    // Netplan makes one unit for each network card.
    CONNECTION_PROGRAMS.contains(&program) || program.starts_with("netplan-")
}

/// Whether one of `fields` holds what the user typed, in any case.
pub fn matches_filter(filter: &str, fields: &[&str]) -> bool {
    let filter = filter.trim().to_lowercase();
    fields
        .iter()
        .any(|field| field.to_lowercase().contains(&filter))
}

const MESSAGE_LEN: usize = 400;

/// What the host said about a failed command, fit for a few lines of text.
pub fn host_message(output: &CommandOutput) -> String {
    let said = [&output.stderr, &output.stdout]
        .into_iter()
        .map(|text| {
            let lines: Vec<String> = text
                .lines()
                .map(|line| clean_text(line).trim().to_string())
                .filter(|line| !line.is_empty())
                .collect();
            lines.join(" ")
        })
        .find(|text| !text.is_empty());
    match (said, output.exit_code) {
        (Some(text), _) => match tr_known(&text) {
            Some(known) => known.to_string(),
            None => text.chars().take(MESSAGE_LEN).collect(),
        },
        (None, Some(code)) => trf!("It ended with exit code {code}.", code = code),
        (None, None) => tr("It ended without an exit code.").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str, stderr: &str, exit_code: Option<u32>) -> CommandOutput {
        CommandOutput {
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            exit_code,
            is_truncated: false,
        }
    }

    #[test]
    fn only_tools_with_a_program_show() {
        assert_eq!(parse_programs("end\n").tools(), []);
        let podman = parse_programs("podman\nproc\nend\n");
        assert_eq!(podman.engine, Some(Engine::Podman));
        assert_eq!(podman.tools(), [Tool::Docker, Tool::Ports]);
        let both = parse_programs("docker\r\npodman\r\ntmux\r\nend\r\n");
        assert_eq!(both.engine, Some(Engine::Docker));
        assert_eq!(both.tools(), [Tool::Docker, Tool::Tmux]);
        let all = parse_programs("docker\ntmux\nss\nsystemd\njournal\nprocesses-linux\nend\n");
        assert_eq!(
            all.tools(),
            [
                Tool::Docker,
                Tool::Services,
                Tool::Processes,
                Tool::Ports,
                Tool::Tmux
            ]
        );
    }

    #[test]
    fn only_a_refusal_of_sudo_counts_as_one() {
        let refused = |stderr: &str| is_sudo_refused(&output("", stderr, Some(1)));
        let warning = "sudo: unable to resolve host web: Name or service not known\n";
        assert!(!refused(warning));
        assert!(refused(&format!("{warning}sudo: a password is required")));
        assert!(refused("bob is not in the sudoers file."));
        for missing in ["sh: 1: sudo: not found", "bash: sudo: command not found"] {
            assert!(!refused(missing), "{missing}");
            assert!(is_sudo_missing(&output("", missing, Some(127))));
        }
        assert!(!refused("sudo: systemctl: command not found"));
    }

    #[test]
    fn a_refused_command_says_why() {
        let error = ToolError::from(CommandError::Refused("connection closed".to_string()));
        assert_eq!(error.detail.as_deref(), Some("connection closed"));
    }

    #[test]
    fn a_filter_finds_any_field_in_any_case() {
        assert!(matches_filter(" NGI ", &["x", "nginx"]));
        assert!(matches_filter("", &["x"]));
        assert!(!matches_filter("web", &["x", ""]));
    }

    #[test]
    fn a_failure_says_what_the_host_said() {
        assert_eq!(
            host_message(&output("out", "\n\u{1b}[31mbad\u{7}\nthing\n", Some(1))),
            "[31mbad thing"
        );
        assert_eq!(
            host_message(&output("on stdout\n", " \n", Some(1))),
            "on stdout"
        );
        assert_eq!(
            host_message(&output("", "", Some(9))),
            "It ended with exit code 9."
        );
        let long = "x".repeat(5000);
        assert_eq!(host_message(&output("", &long, Some(1))).len(), MESSAGE_LEN);
    }

    #[cfg(unix)]
    #[test]
    fn the_probe_runs_under_sh() {
        let output = std::process::Command::new("sh")
            .args(["-c", PROBE_SCRIPT])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).ends_with("end\n"));
    }
}
