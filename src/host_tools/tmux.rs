//! The tmux sessions of the user who is signed in.

use crate::i18n::tr;
use flint_core::remote_command::CommandOutput;

use super::{clean_text, host_message, ToolError};

/// The name comes last: it may hold spaces. `-u` keeps its non-ASCII letters,
/// which tmux turns into `_` in the C locale.
pub const LIST_SCRIPT: &str = "tmux -u list-sessions -F \
    '#{session_id} #{session_windows} #{session_attached} #{session_name}'";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TmuxSession {
    /// `$` and digits. A name would match other sessions by its start.
    id: String,
    pub name: String,
    pub windows: u32,
    pub is_attached: bool,
}

impl TmuxSession {
    pub fn attach_command(&self) -> String {
        format!("tmux attach -t {}", crate::shell::shell_quote(&self.id))
    }
}

/// Attaches to the session when it is there already. tmux expands `#(...)` in
/// a new session's name, so a `#` is doubled.
pub fn new_session_command(name: &str) -> String {
    let name = name.replace('#', "##");
    format!(
        "tmux new-session -A -s {}",
        crate::shell::shell_quote(&name)
    )
}

pub fn read_sessions(output: &CommandOutput) -> Result<Vec<TmuxSession>, ToolError> {
    if output.is_success() {
        return Ok(output.stdout.lines().filter_map(parse_session).collect());
    }
    if has_no_server(&output.stderr) {
        return Ok(Vec::new());
    }
    Err(ToolError::new(
        tr("tmux reported an error."),
        Some(host_message(output)),
    ))
}

fn has_no_server(stderr: &str) -> bool {
    let is_missing = stderr.contains("No such file") || stderr.contains("Connection refused");
    stderr.contains("no server running")
        || stderr.contains("no sessions")
        || (stderr.contains("error connecting to") && is_missing)
}

fn parse_session(line: &str) -> Option<TmuxSession> {
    let mut fields = line.splitn(4, ' ');
    let id = fields.next()?;
    let number = id.strip_prefix('$')?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(TmuxSession {
        id: id.to_string(),
        windows: fields.next()?.parse().ok()?,
        is_attached: fields.next()? != "0",
        name: clean_text(fields.next()?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str, stderr: &str, exit_code: u32) -> CommandOutput {
        CommandOutput {
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            exit_code: Some(exit_code),
            is_truncated: false,
        }
    }

    #[test]
    fn sessions_are_read_with_any_name() {
        let listed = "$0 1 0 web\n$12 3 2 my work $(id) \"q\"\n$3 1 0 \u{1b}[31mred\n$x 1 0 bad\n";
        let sessions = read_sessions(&output(listed, "", 0)).unwrap();
        let names: Vec<_> = sessions.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["web", "my work $(id) \"q\"", "[31mred"]);
        assert_eq!(sessions[1].windows, 3);
        assert!(sessions[1].is_attached && !sessions[0].is_attached);
        assert_eq!(sessions[1].attach_command(), "tmux attach -t '$12'");
    }

    #[test]
    fn no_server_is_an_empty_list_not_an_error() {
        for text in [
            "no server running on /tmp/tmux-1000/default",
            "error connecting to /tmp/tmux-1000/default (No such file or directory)",
            "error connecting to /tmp/tmux-1000/default (Connection refused)",
        ] {
            assert_eq!(
                read_sessions(&output("", text, 1)),
                Ok(Vec::new()),
                "{text}"
            );
        }
        let denied = "error connecting to /tmp/tmux-1000/default (Permission denied)";
        let error = read_sessions(&output("", denied, 1)).unwrap_err();
        assert_eq!(error.detail.as_deref(), Some(denied));
    }

    #[test]
    fn a_new_name_is_quoted_and_not_expanded() {
        assert_eq!(
            new_session_command("it's #(id) $(id)!"),
            r"tmux new-session -A -s 'it'\''s ##(id) $(id)'\!''"
        );
    }
}
