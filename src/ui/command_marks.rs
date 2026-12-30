//! Commands that the shell marks: their state on the terminal's tab, the notification when a
//! long one finishes, and the setup of the marks on a host.

use std::time::Duration;

use flint_core::shell_setup::{marks_setup_script, read_marks_setup, MarksSetup};
use flint_core::term_emulator::{clean_text, CommandEvent, CommandExit};
use gpui::{App, Context, Entity, SystemNotification, Window};

use crate::host_tools::ToolError;
use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::trf;
use crate::ui::app_view::AppView;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::server_session::{ServerSession, ServerSessionEvent};
use crate::ui::terminal_view::{TerminalEvent, TerminalView};

/// A shorter command would only make its tab flicker.
const SHOWN_AFTER: Duration = Duration::from_secs(1);
const NOTIFY_AFTER: Duration = Duration::from_secs(10);
const SETUP_LIMIT: Duration = Duration::from_secs(20);
const NOTIFICATION_TAG: &str = "flint.command.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CommandStatus {
    Running,
    /// This and the next only until the terminal is looked at.
    Done,
    Failed,
}

/// What the tab shows of a command that ended after `duration`.
fn status_after(exit: CommandExit, duration: Duration, is_shown: bool) -> Option<CommandStatus> {
    if is_shown || duration < SHOWN_AFTER {
        return None;
    }
    Some(match exit {
        CommandExit::Failed(_) => CommandStatus::Failed,
        CommandExit::Ok | CommandExit::Unknown => CommandStatus::Done,
    })
}

impl TerminalView {
    pub(crate) fn follow_command(&mut self, event: CommandEvent, cx: &mut Context<Self>) {
        self.running_task = None;
        match event {
            CommandEvent::Started => {
                self.set_command_status(None, cx);
                self.running_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SHOWN_AFTER).await;
                    this.update(cx, |view, cx| {
                        view.set_command_status(Some(CommandStatus::Running), cx)
                    })
                    .ok();
                }));
            }
            CommandEvent::Ended { exit, duration } => {
                let status = status_after(exit, duration, self.unseen.is_shown);
                self.set_command_status(status, cx);
                if duration >= NOTIFY_AFTER {
                    cx.emit(TerminalEvent::LongCommandEnded { exit, duration });
                }
            }
            CommandEvent::Lost => self.set_command_status(None, cx),
        }
    }

    fn set_command_status(&mut self, status: Option<CommandStatus>, cx: &mut Context<Self>) {
        if self.command_status != status {
            self.command_status = status;
            cx.emit(TerminalEvent::CommandStatusChanged);
        }
    }

    /// `None` for a full-screen program too: it is used, not waited for.
    pub(crate) fn shown_command_status(&self) -> Option<CommandStatus> {
        self.command_status
            .filter(|status| *status != CommandStatus::Running || !self.has_full_screen_program())
    }

    pub(crate) fn can_set_up_marks(&self) -> bool {
        !self.is_local
            && !self.has_exited
            && !self.shell.has_command_marks()
            && !self.has_full_screen_program()
            // tmux keeps the marks to itself.
            && !self.tmux.is_some_and(|tmux| tmux.is_inside())
    }
}

impl ServerSession {
    /// The result to show for the whole session: a failure counts more.
    pub(crate) fn finished_status(&self, cx: &App) -> Option<CommandStatus> {
        let ended = |status| {
            let mut terminals = self.terminals.iter();
            terminals
                .any(|terminal| terminal.read(cx).command_status == Some(status))
                .then_some(status)
        };
        ended(CommandStatus::Failed).or_else(|| ended(CommandStatus::Done))
    }

    pub(crate) fn ask_to_set_up_marks(&self, window: &mut Window, cx: &mut Context<Self>) {
        let question = Question {
            title: trf!(
                "Set up command marks on {host}?",
                host = self.conn_info.display_name()
            )
            .into(),
            message: tr(
                "flint adds a line to the shell settings on this host (.bashrc or .zshrc) and a \
                 small file in ~/.config/flint. Then it knows when a command finishes, shows the \
                 result on the tab and can jump between commands.",
            )
            .into(),
            preview: None,
            confirm_label: tr("Set up").into(),
            is_danger: false,
        };
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| this.set_up_marks(cx)).ok();
        });
    }

    fn set_up_marks(&self, cx: &mut Context<Self>) {
        let connection = self.connection.clone().filter(|_| self.is_connected());
        let host = self.conn_info.display_name().to_string();
        cx.spawn(async move |this, cx| {
            let answer = match connection {
                Some(connection) => {
                    let script = marks_setup_script();
                    connection.run_script(&script, None, SETUP_LIMIT).await
                }
                None => Err(flint_core::remote_command::CommandError::Closed),
            };
            let result = answer
                .map_err(|error| ToolError::from(error).title)
                .and_then(|output| {
                    read_marks_setup(&output).ok_or_else(|| {
                        let reason = output.stderr.lines().last().unwrap_or_default();
                        clean_text(reason)
                    })
                });
            let event = match result {
                Ok(setup) => {
                    tracing::info!(%host, ?setup, "command marks set up");
                    setup_event(&setup, &host)
                }
                Err(error) => {
                    tracing::error!(%host, %error, "failed to set up command marks");
                    ServerSessionEvent::Failed(trf!(
                        "Could not set up command marks on {host}: {error}",
                        host = host,
                        error = error
                    ))
                }
            };
            this.update(cx, |_, cx| cx.emit(event)).ok();
        })
        .detach();
    }
}

fn setup_event(setup: &MarksSetup, host: &str) -> ServerSessionEvent {
    let done = |message: &str| ServerSessionEvent::StatusChanged(message.to_string());
    match setup {
        MarksSetup::Added => done(tr("Command marks are ready. Open a new terminal.")),
        MarksSetup::AlreadyThere => {
            done(tr("Command marks are there already. Open a new terminal."))
        }
        MarksSetup::BuiltIn => done(tr("fish marks its commands by itself.")),
        MarksSetup::TooOld(shell) | MarksSetup::OtherShell(shell) => {
            ServerSessionEvent::Failed(trf!(
                "{host} uses {shell}. Command marks need bash 4.4, zsh or fish 4.",
                host = host,
                shell = clean_text(shell)
            ))
        }
    }
}

impl AppView {
    /// Only for a user who looks at another app: here the tab tells. Notifications show on a
    /// locked screen, so the command itself is left out.
    pub(crate) fn notify_command_ended(
        &self,
        terminal: &Entity<TerminalView>,
        exit: CommandExit,
        duration: Duration,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if window.is_window_active() || !Preferences::is_command_notice_on(cx) {
            return;
        }
        let title = match exit {
            CommandExit::Failed(code) => trf!("Command failed with code {code}", code = code),
            CommandExit::Ok | CommandExit::Unknown => tr("Command finished").to_string(),
        };
        let terminal = terminal.read(cx);
        let body = format!("{} \u{b7} {}", terminal.host_name, duration_text(duration));
        let tag = format!("{NOTIFICATION_TAG}{}", terminal.tile_id.number());
        window.request_attention();
        cx.show_system_notification(SystemNotification {
            tag: tag.into(),
            title: title.into(),
            body: body.into(),
            actions: Vec::new(),
        });
    }

    /// The user clicked a notification: one about a command leads to its terminal.
    pub(crate) fn follow_notification(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tile) = tag.strip_prefix(NOTIFICATION_TAG) else {
            return;
        };
        let found = self.tabs.iter().find_map(|session| {
            let terminals = &session.read(cx).terminals;
            let ix = terminals
                .iter()
                .position(|terminal| terminal.read(cx).tile_id.number().to_string() == tile)?;
            Some((session.clone(), ix))
        });
        if let Some((session, ix)) = found {
            self.show_session(&session, window, cx);
            session.update(cx, |session, cx| session.activate_terminal(ix, cx));
        }
    }
}

fn duration_text(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    if hours > 0 {
        trf!("{hours} h {minutes} min", hours = hours, minutes = minutes)
    } else if minutes > 0 {
        trf!(
            "{minutes} min {seconds} s",
            minutes = minutes,
            seconds = seconds % 60
        )
    } else {
        trf!("{seconds} s", seconds = seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_tells_only_of_a_long_command_nobody_saw_end() {
        let (short, long) = (Duration::from_millis(900), Duration::from_secs(3));
        let (ok, failed) = (CommandExit::Ok, CommandExit::Failed(2));
        assert_eq!(status_after(ok, long, false), Some(CommandStatus::Done));
        assert_eq!(
            status_after(failed, long, false),
            Some(CommandStatus::Failed)
        );
        assert_eq!(status_after(failed, long, true), None);
        assert_eq!(status_after(failed, short, false), None);
    }

    #[test]
    fn a_duration_shows_its_two_largest_units() {
        let text = |seconds| duration_text(Duration::from_secs(seconds));
        assert_eq!(text(12), "12 s");
        assert_eq!(text(134), "2 min 14 s");
        assert_eq!(text(3600 + 65), "1 h 1 min");
    }
}
