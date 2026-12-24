//! What the Tools tab of the server panel runs on a host, and the parsing of
//! what it prints. Names in the output are other people's text: they are for
//! display only and never go into a command.

pub mod containers;
pub mod ports;
pub mod tmux;

use containers::Engine;
use flint_core::remote_command::{CommandError, CommandOutput};
pub use flint_core::term_emulator::clean_text;

/// Names the programs that exist, one per line.
pub const PROBE_SCRIPT: &str = r#"for program in docker podman tmux ss netstat lsof; do
command -v $program >/dev/null 2>&1 && echo $program
done
[ -r /proc/net/tcp ] && echo proc
echo end"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Docker,
    Ports,
    Tmux,
}

/// The tools this host has something for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Programs {
    pub engine: Option<Engine>,
    pub has_ports: bool,
    pub has_tmux: bool,
}

impl Programs {
    pub fn tools(self) -> Vec<Tool> {
        [
            (self.engine.is_some(), Tool::Docker),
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
    Programs {
        engine,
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
            CommandError::Closed => Self::new("The connection is closed.", None),
            CommandError::TimedOut => Self::new("The host did not answer in time.", None),
            CommandError::Refused(reason) => Self::new(
                "The host refused to run a command.",
                Some(clean_text(&reason)),
            ),
        }
    }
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
        (Some(text), _) => text.chars().take(MESSAGE_LEN).collect(),
        (None, Some(code)) => format!("It ended with exit code {code}."),
        (None, None) => "It ended without an exit code.".to_string(),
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
