//! Which tmux session each terminal of a host is in, for a host set to always open in tmux.

use flint_core::session_log::SessionLog;

use crate::shell::ShellHandle;
use crate::ssh::{SshConnection, SshError};
use crate::tmux::{session_name, TmuxStart};

/// The session a terminal was opened for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TmuxTab {
    pub(crate) number: usize,
    pub(crate) start: TmuxStart,
}

impl TmuxTab {
    /// Its programs go on when the terminal closes.
    pub(crate) fn is_inside(&self) -> bool {
        self.start != TmuxStart::PlainShell
    }
}

#[derive(Default)]
pub(crate) struct TmuxSessions {
    /// The host's switch.
    pub(crate) is_on: bool,
    /// What the tab this one replaces had open.
    pub(crate) reopen: Vec<usize>,
    /// Asked for, and not open yet.
    opening: Vec<usize>,
}

impl TmuxSessions {
    /// The first free session, for a new terminal next to those in `open`. Give it back with
    /// `end_opening`.
    pub(crate) fn begin_opening(&mut self, open: &[usize]) -> Option<usize> {
        if !self.is_on {
            return None;
        }
        let number = (1..).find(|number| !open.contains(number) && !self.opening.contains(number));
        self.opening.extend(number);
        number
    }

    pub(crate) fn end_opening(&mut self, number: Option<usize>) {
        self.opening.retain(|opening| Some(*opening) != number);
    }

    /// The shells to open on a new connection, each with its session. `open` are those of the
    /// terminals from before; a tab comes back to the session it had.
    pub(crate) fn on_connect(&mut self, open: Vec<Option<usize>>) -> Vec<Option<usize>> {
        let reopen = std::mem::take(&mut self.reopen);
        if !open.is_empty() {
            return open;
        }
        if self.is_on && !reopen.is_empty() {
            return reopen.into_iter().map(Some).collect();
        }
        vec![self.is_on.then_some(1)]
    }
}

/// A shell on the host, in its tmux session when it has one.
pub(crate) async fn open_shell(
    conn: &SshConnection,
    rows: u16,
    cols: u16,
    number: Option<usize>,
    log: Option<SessionLog>,
) -> Result<(ShellHandle, Option<TmuxTab>), SshError> {
    let Some(number) = number else {
        return Ok((conn.open_shell(rows, cols, log).await?, None));
    };
    let (shell, start) = conn
        .open_tmux_shell(rows, cols, session_name(number), log)
        .await?;
    Ok((shell, Some(TmuxTab { number, start })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_terminal_takes_the_first_free_session() {
        let mut sessions = TmuxSessions::default();
        assert_eq!(sessions.begin_opening(&[]), None);
        sessions.is_on = true;
        assert_eq!(sessions.begin_opening(&[1, 3]), Some(2));
        // A second one asked for before the first has opened.
        assert_eq!(sessions.begin_opening(&[1, 3]), Some(4));
        sessions.end_opening(Some(2));
        assert_eq!(sessions.begin_opening(&[1, 3]), Some(2));
        assert_eq!(sessions.begin_opening(&[]), Some(1));
    }

    #[test]
    fn a_reconnect_gives_every_tab_its_session_back() {
        let mut sessions = TmuxSessions {
            is_on: true,
            ..Default::default()
        };
        assert_eq!(sessions.on_connect(Vec::new()), [Some(1)]);
        // The middle one was opened for a command, so it stays outside tmux.
        let open = vec![Some(2), None, Some(1)];
        assert_eq!(sessions.on_connect(open.clone()), open);
        // A reconnect by hand replaces the whole tab.
        sessions.reopen = vec![1, 3];
        assert_eq!(sessions.on_connect(Vec::new()), [Some(1), Some(3)]);
        assert_eq!(sessions.on_connect(Vec::new()), [Some(1)]);
        // The switch went off: what is open stays, a new connection is plain.
        sessions.is_on = false;
        assert_eq!(sessions.on_connect(open.clone()), open);
        sessions.reopen = vec![1, 3];
        assert_eq!(sessions.on_connect(Vec::new()), [None]);
    }
}
