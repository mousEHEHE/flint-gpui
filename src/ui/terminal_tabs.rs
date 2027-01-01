//! Terminal tabs: several shells for one host over the same SSH connection,
//! so a second shell needs no second login. Also the session header with the
//! switches for the file panes and for where the terminal sits.
//!
//! The methods belong to `ServerSession`. They live here so that
//! `server_session.rs` stays about the connection lifecycle.

use gpui::prelude::*;
use gpui::{
    div, px, relative, AnyElement, App, Axis, ClickEvent, Context, Entity, Focusable as _,
    MouseButton, MouseDownEvent, SharedString, Window,
};
use gpui_component::{
    h_flex,
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
};

use crate::core_errors::tr_error;
use crate::host_tools::Tool;
use crate::i18n::tr;
use crate::preferences::{Preferences, TerminalPosition};
use crate::shell::ShellHandle;
use crate::ssh::AuthCredential;
use crate::theme;
use crate::tmux::TmuxStart;
use crate::ui::command_marks::CommandStatus;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::context_menu::{ContextMenu, ContextMenuItem};
use crate::ui::controls::{self, TabStop as _};
use crate::ui::grid_layout::{Pane, Rect, TileId};
use crate::ui::image_paste;
use crate::ui::keymap;
use crate::ui::rems_from_px;
use crate::ui::server_panel::ServerTools;
use crate::ui::server_session::{ServerSession, ServerSessionEvent};
use crate::ui::session_recording;
use crate::ui::sftp_browser::SftpBrowser;
use crate::ui::shortcut_hints;
use crate::ui::sidebar::unseen_dot;
use crate::ui::sudo_prompt::SudoOffer;
use crate::ui::terminal_grid::{dragged_border, render_border};
use crate::ui::terminal_palette::TerminalColors;
use crate::ui::terminal_view::{TerminalEvent, TerminalView};
use crate::ui::tmux_tabs::{self, OldScreen, TmuxTab};
use crate::{trf, trn};
use zeroize::Zeroizing;

/// Also where the task and forward popovers start, just under it.
/// A toggle inside a segmented track: the track's 28 less its padding.
const SEGMENT_ITEM_HEIGHT: f32 = 24.;

/// Tabs past this would not fit the header. It is also close to what a server
/// allows: OpenSSH's default `MaxSessions` is 10 and SFTP takes two of them.
const MAX_TERMINALS: usize = 8;

/// Why a file cannot open in a new tab: every tab is taken, or the session is
/// not connected.
fn full_or_offline_status(terminal_count: usize, name: &str) -> String {
    if terminal_count >= MAX_TERMINALS {
        trf!("Close a terminal tab to open {name}", name = name)
    } else {
        trf!("Can't open {name}: not connected", name = name)
    }
}

/// What a new terminal starts with.
struct Startup {
    /// Typed into the shell.
    input: Vec<u8>,
    /// Names the tab.
    label: String,
    edited_file: Option<String>,
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The terminals a session tab shows at once. `None` when it is one.
pub(crate) type SplitPanes = Option<Pane>;

/// The panes and the active tab when only the terminals in `open` are left. A closed pane
/// gives its room to its neighbour, and the keys too if it was `active`. `tab` is the active
/// tab until then.
fn panes_left(
    mut split: SplitPanes,
    mut active: Option<TileId>,
    tab: usize,
    open: &[TileId],
) -> (SplitPanes, usize) {
    let panes = split.as_ref().map(Pane::tiles).unwrap_or_default();
    for closed in panes.into_iter().filter(|pane| !open.contains(pane)) {
        if active == Some(closed) {
            active = split.as_ref().and_then(|layout| layout.heir(closed));
        }
        split = split.and_then(|layout| layout.close(closed));
    }
    let active = active.and_then(|active| open.iter().position(|id| *id == active));
    (
        split.filter(|layout| matches!(layout, Pane::Split(_))),
        active.unwrap_or(tab.min(open.len().saturating_sub(1))),
    )
}

/// Two panes share the room along `axis`. More are laid out evenly, or each new one would be
/// half as big as the last.
fn with_new_pane(mut layout: Pane, active: TileId, new: TileId, axis: Axis) -> SplitPanes {
    layout.split(active, new, axis);
    let panes = layout.tiles();
    if panes.len() > 2 {
        return Pane::even(&panes);
    }
    Some(layout)
}

/// A terminal tab being dragged onto a pane. `session` keeps the drop to the
/// strip it came from. The terminal, not its index: a shell that exits
/// mid-drag shifts the tabs after it.
#[derive(Clone)]
pub(crate) struct DraggedTerminalTab {
    session: gpui::EntityId,
    terminal: gpui::EntityId,
}

/// What the user is about to do while something still runs.
#[derive(Clone, Copy)]
pub(crate) enum Closing {
    Terminal,
    Terminals,
    Tab,
    Host,
    Hosts,
    App,
}

impl Closing {
    fn consequence(self, stops_one: bool) -> &'static str {
        match (self, stops_one) {
            (Self::Terminal, true) => tr("Closing the terminal stops it."),
            (Self::Terminal, false) => tr("Closing the terminal stops them."),
            (Self::Terminals, true) => tr("Closing the terminals stops it."),
            (Self::Terminals, false) => tr("Closing the terminals stops them."),
            (Self::Tab, true) => tr("Closing the tab stops it."),
            (Self::Tab, false) => tr("Closing the tab stops them."),
            (Self::Host, true) => tr("Deleting the host stops it."),
            (Self::Host, false) => tr("Deleting the host stops them."),
            (Self::Hosts, true) => tr("Deleting the hosts stops it."),
            (Self::Hosts, false) => tr("Deleting the hosts stops them."),
            (Self::App, true) => tr("Quitting stops it."),
            (Self::App, false) => tr("Quitting stops them."),
        }
    }
}

/// "2 transfers and 1 full-screen program still running in web. Closing the tab stops
/// them." `None` when nothing runs.
pub(crate) fn running_work_note(
    transfers: usize,
    programs: usize,
    place: Option<&str>,
    closing: Closing,
) -> Option<String> {
    let transfer_text = trn!(transfers, "{count} transfer", "{count} transfers");
    let program_text = trn!(
        programs,
        "{count} full-screen program",
        "{count} full-screen programs"
    );
    let work = match (transfers, programs) {
        (0, 0) => return None,
        (_, 0) => transfer_text,
        (0, _) => program_text,
        _ => trf!(
            "{transfers} and {programs}",
            transfers = transfer_text,
            programs = program_text
        ),
    };
    let still_running = match place {
        Some(place) => trf!(
            "{work} still running in {place}.",
            work = work,
            place = place
        ),
        None => trf!("{work} still running.", work = work),
    };
    let consequence = closing.consequence(transfers + programs == 1);
    Some(format!("{still_running} {consequence}"))
}

/// Closing the tab removes the part files of its paused transfers. A quit keeps most of them.
pub(crate) fn paused_note(count: usize) -> Option<String> {
    (count > 0).then(|| {
        trn!(
            count,
            "{count} paused transfer cannot be resumed afterwards.",
            "{count} paused transfers cannot be resumed afterwards."
        )
    })
}

impl ServerSession {
    pub fn active_terminal(&self) -> Option<&Entity<TerminalView>> {
        self.terminals.get(self.active_terminal)
    }

    pub(crate) fn active_tile(&self, cx: &App) -> Option<TileId> {
        Some(self.active_terminal()?.read(cx).tile_id)
    }

    pub(crate) fn tab_of(&self, tile: TileId, cx: &App) -> Option<usize> {
        self.terminals
            .iter()
            .position(|terminal| terminal.read(cx).tile_id == tile)
    }

    /// Show `split` with the keys in `active`, less the terminals that are gone.
    pub(crate) fn set_open_panes(&mut self, split: SplitPanes, active: Option<TileId>, cx: &App) {
        let open: Vec<TileId> = self
            .terminals
            .iter()
            .map(|terminal| terminal.read(cx).tile_id)
            .collect();
        (self.split, self.active_terminal) = panes_left(split, active, self.active_terminal, &open);
    }

    /// Wrap a freshly opened shell in a terminal tab at the end of the strip.
    /// `is_local`: the shell runs on this computer, not on the server.
    pub(crate) fn add_terminal(
        &mut self,
        shell: ShellHandle,
        is_local: bool,
        tmux: Option<TmuxTab>,
        cx: &mut Context<Self>,
    ) {
        // The server's command history is no help in a shell on this computer.
        let history = if is_local {
            Vec::new()
        } else {
            self.shell_history.clone()
        };
        // A session from before may be on another machine by now, with a `sudo` of its own.
        let is_attached = tmux.is_some_and(|tmux| tmux.start == TmuxStart::Attached);
        let sudo_offer = match is_local || is_attached {
            true => None,
            false => self.sudo_offer(),
        };
        let host_name = match is_local {
            true => tr("Local"),
            false => self.conn_info.display_name(),
        };
        let terminal = cx.new(|cx| {
            let mut view = TerminalView::new(shell, cx);
            view.host_name = host_name.to_string();
            view.is_local = is_local;
            view.tmux = tmux;
            view.sudo_offer = sudo_offer;
            if !history.is_empty() {
                view.set_history(history, cx);
            }
            view
        });
        cx.subscribe(
            &terminal,
            |this, terminal, event: &TerminalEvent, cx| match event {
                TerminalEvent::Exited => this.close_exited_terminal(&terminal, cx),
                TerminalEvent::FilesDropped(paths) => {
                    this.upload_dropped_files(&terminal, paths, cx)
                }
                TerminalEvent::ImagePasted(image) => {
                    this.upload_pasted_image(&terminal, image.clone(), cx)
                }
                TerminalEvent::HiddenOutput => {
                    if this.unseen.note_output() {
                        cx.emit(ServerSessionEvent::UnseenOutput);
                    }
                }
                TerminalEvent::TabChanged => cx.notify(),
                TerminalEvent::CommandStatusChanged => {
                    cx.emit(ServerSessionEvent::UnseenOutput);
                    cx.notify();
                }
                TerminalEvent::LongCommandEnded { exit, duration } => {
                    cx.emit(ServerSessionEvent::LongCommandEnded {
                        terminal: terminal.clone(),
                        exit: *exit,
                        duration: *duration,
                    });
                }
                TerminalEvent::MarksSetupRequested => {
                    cx.emit(ServerSessionEvent::MarksSetupRequested)
                }
                TerminalEvent::FillPasswordRequested => this.fill_password(&terminal, cx),
                // For the terminal grid.
                TerminalEvent::Typed(_) => {}
            },
        )
        .detach();
        self.terminals.push(terminal);
    }

    /// Only for a host the user signs in to with a password of their own.
    fn sudo_offer(&self) -> Option<SudoOffer> {
        if !self.can_offer_password {
            return None;
        }
        let route = self.route.lock().expect("route mutex");
        fillable_password(&route.target.credential)?;
        Some(SudoOffer::new(
            route.target.username.clone(),
            self.conn_info.display_name().to_string(),
        ))
    }

    /// The password the chip would offer, for the same hosts only.
    pub(crate) fn saved_sudo_password(&self) -> Option<Zeroizing<String>> {
        if !self.can_offer_password {
            return None;
        }
        let route = self.route.lock().expect("route mutex");
        fillable_password(&route.target.credential).map(|saved| Zeroizing::new(saved.to_string()))
    }

    /// The user pressed the chip or its shortcut at the `sudo` prompt.
    fn fill_password(&self, terminal: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let offer = terminal.read(cx).sudo_offer.as_ref();
        if !self.is_connected() || !offer.is_some_and(SudoOffer::is_shown) {
            return;
        }
        let line = {
            let route = self.route.lock().expect("route mutex");
            fillable_password(&route.target.credential).map(password_line)
        };
        let Some(line) = line else { return };
        tracing::info!(host = %self.conn_info.display_name(), "filling the saved password at a sudo prompt");
        // The worker wipes the bytes once they are sent.
        terminal.update(cx, |terminal, cx| terminal.send_input(line, cx));
    }

    /// Upload files dropped on a server shell into the folder the file pane
    /// shows, and type where they land.
    fn upload_dropped_files(
        &mut self,
        terminal: &Entity<TerminalView>,
        paths: &[std::path::PathBuf],
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.browser.clone() else {
            cx.emit(ServerSessionEvent::Failed(
                tr("Can't upload: SFTP is not open").to_string(),
            ));
            return;
        };
        let Some(dir) = browser.update(cx, |browser, cx| browser.upload_from_terminal(paths, cx))
        else {
            return;
        };
        tracing::info!(
            count = paths.len(),
            dir,
            "uploading files dropped on the terminal"
        );
        let typed: Vec<String> = paths
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| {
                let remote = format!("{}/{}", dir.trim_end_matches('/'), name.to_string_lossy());
                crate::ui::terminal_view::shell_quote(&remote)
            })
            .collect();
        terminal.update(cx, |terminal, cx| terminal.type_paths(&typed, cx));
    }

    /// Upload an image pasted into a server shell, then type where it is.
    fn upload_pasted_image(
        &mut self,
        terminal: &Entity<TerminalView>,
        image: gpui::Image,
        cx: &mut Context<Self>,
    ) {
        let browser = self.browser.as_ref().filter(|_| self.is_connected());
        let Some(browser) = browser else {
            cx.emit(ServerSessionEvent::Failed(
                tr("Can't upload the image: SFTP is not open").to_string(),
            ));
            return;
        };
        tracing::info!(bytes = image.bytes.len(), "uploading a pasted image");
        cx.emit(ServerSessionEvent::StatusChanged(
            tr("Uploading the image\u{2026}").to_string(),
        ));
        let (sftp, home) = browser.read(cx).upload_home();
        let upload = image_paste::upload(sftp, cx.background_executor().clone(), home, image);
        let terminal = terminal.downgrade();
        cx.spawn(async move |this, cx| {
            let result = upload.await;
            this.update(cx, |this, cx| {
                let path = match result {
                    Ok(path) => path,
                    Err(e) => {
                        tracing::warn!(?e, "a pasted image was not uploaded");
                        cx.emit(ServerSessionEvent::Failed(trf!(
                            "Could not upload the image: {error}",
                            error = tr_error(&e)
                        )));
                        return;
                    }
                };
                cx.emit(ServerSessionEvent::StatusChanged(
                    tr("Image uploaded").to_string(),
                ));
                let open = terminal.upgrade().filter(|t| this.terminals.contains(t));
                let Some(terminal) = open.filter(|t| !t.read(cx).has_exited) else {
                    return;
                };
                let typed = crate::ui::terminal_view::shell_quote(&path);
                terminal.update(cx, |terminal, cx| terminal.type_paths(&[typed], cx));
            })
            .ok();
        })
        .detach();
    }

    fn is_server_terminal(&self, ix: usize, cx: &App) -> bool {
        self.terminals
            .get(ix)
            .is_some_and(|terminal| self.is_local || !terminal.read(cx).is_local)
    }

    /// The tmux session of each server terminal, `None` for one outside tmux.
    pub(crate) fn tmux_numbers(&self, cx: &App) -> Vec<Option<usize>> {
        (0..self.terminals.len())
            .filter(|&ix| self.is_server_terminal(ix, cx))
            .map(|ix| self.terminals[ix].read(cx).tmux.map(|tmux| tmux.number))
            .collect()
    }

    /// The screens for a reconnect that keeps every server terminal.
    pub(crate) fn server_screens(&self, cx: &App) -> Vec<OldScreen> {
        (0..self.terminals.len())
            .filter(|&ix| self.is_server_terminal(ix, cx))
            .map(|ix| self.terminals[ix].read(cx).old_screen())
            .collect()
    }

    /// The screens for a tab that replaces this one: as many terminals as it will open, so those
    /// in tmux, or else only the one in front.
    pub(crate) fn take_screens_for_new_tab(&mut self, cx: &App) -> Vec<OldScreen> {
        let Some(front) = self.server_terminal(cx) else {
            // It never connected, and still holds those of the tab before it.
            return std::mem::take(&mut self.old_screens);
        };
        let front = front.read(cx).old_screen();
        let in_tmux: Vec<_> = self
            .server_screens(cx)
            .into_iter()
            .zip(self.tmux_numbers(cx))
            .filter_map(|(screen, number)| number.map(|_| screen))
            .collect();
        if in_tmux.is_empty() {
            return vec![front];
        }
        in_tmux
    }

    /// Where commands for the server go: the terminal in front, or when that
    /// one runs on this computer, another pane, then the first server tab.
    pub(crate) fn server_terminal(&self, cx: &App) -> Option<&Entity<TerminalView>> {
        let panes = self.split.as_ref().map(Pane::tiles).unwrap_or_default();
        std::iter::once(self.active_terminal)
            .chain(panes.into_iter().filter_map(|pane| self.tab_of(pane, cx)))
            .chain(0..self.terminals.len())
            .find(|&ix| self.is_server_terminal(ix, cx))
            .and_then(|ix| self.terminals.get(ix))
    }

    /// A reconnect opened fresh server shells: the server tabs take them,
    /// the local ones keep running as they are.
    pub(crate) fn replace_server_shells(
        &mut self,
        shells: Vec<(ShellHandle, Option<TmuxTab>)>,
        cx: &mut Context<Self>,
    ) {
        let active = self.active_tile(cx);
        let old = std::mem::take(&mut self.terminals);
        let mut shells = shells.into_iter();
        for terminal in old {
            if terminal.read(cx).is_local {
                self.terminals.push(terminal);
            } else if let Some((shell, tmux)) = shells.next() {
                let (title, tile_id) = {
                    let old = terminal.read(cx);
                    (old.title.clone(), old.tile_id)
                };
                self.add_terminal(shell, false, tmux, cx);
                if let Some(new) = self.terminals.last() {
                    let sudo_offer = terminal.update(cx, |old, _| {
                        let was_in_tmux = old.tmux.is_some_and(|tmux| tmux.is_inside());
                        old.sudo_offer.take().filter(|_| was_in_tmux)
                    });
                    new.update(cx, |view, _| {
                        view.title = title;
                        view.tile_id = tile_id;
                        // Of the same session, so it knows which machine is its own.
                        view.sudo_offer = view.sudo_offer.take().or(sudo_offer);
                    });
                }
            }
        }
        // The first connect, or a tab with only local terminals left.
        for (shell, tmux) in shells {
            self.add_terminal(shell, false, tmux, cx);
        }
        // The server may have refused to reopen some of the shells.
        let split = self.split.take();
        self.set_open_panes(split, active, cx);
    }

    pub(crate) fn can_open_terminal(&self) -> bool {
        (self.is_local || !self.terminals.is_empty())
            && self.disconnected.is_none()
            && self.reconnecting.is_none()
            && self.terminals.len() < MAX_TERMINALS
    }

    fn tell_if_full(&self, cx: &mut Context<Self>) {
        if self.terminals.len() >= MAX_TERMINALS {
            cx.emit(ServerSessionEvent::StatusChanged(trf!(
                "Up to {count} terminals in one tab",
                count = MAX_TERMINALS
            )));
        }
    }

    /// Open one more shell on the live connection and show it.
    pub fn open_extra_terminal(&mut self, cx: &mut Context<Self>) {
        self.tell_if_full(cx);
        self.open_terminal(None, cx);
    }

    /// Edit a remote file with the editor from the preferences, in a new tab.
    /// Never in a tab that is open already: its shell may be busy, and the
    /// keys would go to whatever runs there.
    pub(crate) fn edit_in_terminal(&mut self, path: String, cx: &mut Context<Self>) {
        let name = file_name(&path).to_string();
        if !self.can_open_terminal() {
            cx.emit(ServerSessionEvent::Failed(full_or_offline_status(
                self.terminals.len(),
                &name,
            )));
            return;
        }
        let command = Preferences::editor_command(cx);
        let Some(input) = crate::shell::editor_input(&command, &path) else {
            cx.emit(ServerSessionEvent::Failed(trf!(
                "Can't open {name} in the terminal: the name or the editor command has a \
                 control character",
                name = name
            )));
            return;
        };
        tracing::info!(
            host = %self.conn_info.display_name(),
            path,
            command,
            "editing a file in the terminal",
        );
        let startup = Startup {
            input,
            label: name,
            edited_file: Some(path),
        };
        self.open_terminal(Some(startup), cx);
    }

    /// Runs `command` in a new tab. The login shell parses it, and that may be
    /// fish or csh: use plain words and `shell_quote`d ones only.
    pub(crate) fn run_in_new_terminal(
        &mut self,
        command: &str,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_terminal() {
            cx.emit(ServerSessionEvent::Failed(full_or_offline_status(
                self.terminals.len(),
                &label,
            )));
            return;
        }
        // The line editor acts on control characters even in quotes.
        if command.chars().any(char::is_control) {
            cx.emit(ServerSessionEvent::Failed(trf!(
                "Can't open {name}: the command has a control character",
                name = label
            )));
            return;
        }
        tracing::info!(
            host = %self.conn_info.display_name(),
            command,
            "running a command in a new terminal",
        );
        let startup = Startup {
            input: format!(" {command}\r").into_bytes(),
            label,
            edited_file: None,
        };
        self.open_terminal(Some(startup), cx);
    }

    fn open_terminal(&mut self, startup: Option<Startup>, cx: &mut Context<Self>) {
        if !self.can_open_terminal() {
            return;
        }
        if self.is_local {
            self.open_local_terminal(cx);
            return;
        }
        let Some(conn) = self.connection.clone() else {
            return;
        };
        let generation = self.connection_generation;
        // Start at the size of the tab it will replace on screen, so the shell
        // does not draw its first prompt for a default 80x24 grid.
        let (rows, cols) = self
            .active_terminal()
            .and_then(|terminal| terminal.read(cx).grid_size())
            .unwrap_or((24, 80));

        // What a command is typed into must be a fresh shell, and tmux in tmux would nest.
        let open: Vec<usize> = self.tmux_numbers(cx).into_iter().flatten().collect();
        let number = match startup {
            None => self.tmux.begin_opening(&open),
            Some(_) => None,
        };

        cx.spawn(async move |this, cx| {
            let log = session_recording::start(&this, cx);
            let result = tmux_tabs::open_shell(&conn, None, rows, cols, number, log).await;
            this.update(cx, |session, cx| {
                session.tmux.end_opening(number);
                match result {
                    // A reconnect in the meantime replaced every shell. This one
                    // belongs to the old connection, so it is dropped.
                    Ok(_) if session.connection_generation != generation => {
                        session.is_split_pending = false;
                    }
                    Ok(_) if !session.can_open_terminal() => {
                        session.is_split_pending = false;
                        if let Some(startup) = startup {
                            cx.emit(ServerSessionEvent::Failed(full_or_offline_status(
                                session.terminals.len(),
                                &startup.label,
                            )));
                        }
                    }
                    Ok((shell, tmux)) => {
                        session.add_terminal(shell.clone(), false, tmux, cx);
                        if let (Some(startup), Some(terminal)) = (startup, session.terminals.last())
                        {
                            terminal.update(cx, |view, _| {
                                view.startup_label = Some(startup.label);
                                view.edited_file = startup.edited_file;
                            });
                            // The shell is not ready to read yet. The keys wait in the
                            // terminal's input buffer until it is.
                            cx.background_spawn(
                                async move { shell.send_input(startup.input).await },
                            )
                            .detach();
                        }
                        session.show_new_terminal(cx);
                        tracing::info!(
                            host = %session.conn_info.display_name(),
                            count = session.terminals.len(),
                            "extra terminal opened",
                        );
                        cx.notify();
                    }
                    Err(error) => {
                        session.is_split_pending = false;
                        tracing::warn!(
                            host = %session.conn_info.display_name(),
                            %error,
                            "could not open an extra terminal",
                        );
                        // The usual cause is the server's MaxSessions limit.
                        cx.emit(ServerSessionEvent::Failed(trf!(
                            "Could not open another terminal ({error}). \
                         The host may limit sessions per connection.",
                            error = tr_error(&error)
                        )));
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_local_terminal(&mut self, cx: &mut Context<Self>) {
        let (rows, cols) = self
            .active_terminal()
            .and_then(|terminal| terminal.read(cx).grid_size())
            .unwrap_or((24, 80));
        match crate::local_shell::open_local_shell(rows, cols, None) {
            Ok(shell) => {
                self.add_terminal(shell, true, None, cx);
                self.show_new_terminal(cx);
                cx.notify();
            }
            Err(e) => {
                self.is_split_pending = false;
                tracing::warn!(%e, "could not open another local terminal");
                cx.emit(ServerSessionEvent::Failed(trf!(
                    "Could not open another terminal ({error}).",
                    error = tr_error(&e)
                )));
            }
        }
    }

    /// The tab of a local session: its terminals and nothing else.
    pub(crate) fn render_local(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(terminal_view) = self.active_terminal().cloned() else {
            return div()
                .relative()
                .size_full()
                .child(crate::ui::servers_view::list_backdrop(
                    Preferences::is_sidebar_beside_tabs(cx),
                ))
                .into_any_element();
        };
        self.render_terminal_block(&terminal_view, cx)
    }

    /// The tab strip and the terminals under it. The only place that paints
    /// the terminal's pane, so the strip, the panes and the divider of a split
    /// share one see-through layer.
    pub(crate) fn render_terminal_block(
        &self,
        active: &Entity<TerminalView>,
        cx: &Context<Self>,
    ) -> AnyElement {
        v_flex()
            .size_full()
            .overflow_hidden()
            .bg(TerminalColors::current(cx).pane)
            .children(
                self.has_terminal_strip(cx)
                    .then(|| self.render_terminal_strip(cx)),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.render_terminal_area(active, cx)),
            )
            .into_any_element()
    }

    /// Under tabs along the top one shell needs no strip of its own.
    fn has_terminal_strip(&self, cx: &App) -> bool {
        self.terminals.len() > 1 || !Preferences::is_tabs_on_top(cx)
    }

    /// Show the shell just added at the end: next to the pane with the keys when a split
    /// asked for it, otherwise in that whole pane.
    fn show_new_terminal(&mut self, cx: &mut Context<Self>) {
        let new = self.terminals.len() - 1;
        if std::mem::take(&mut self.is_split_pending) && new > 0 {
            self.split_active_pane(new, cx);
        }
        self.activate_terminal(new, cx);
    }

    fn split_active_pane(&mut self, new: usize, cx: &App) {
        let (Some(active), Some(new)) = (self.active_terminal(), self.terminals.get(new)) else {
            return;
        };
        let (active, new) = (active.read(cx), new.read(cx).tile_id);
        // The area can be low and wide under the files, so the pane as it was drawn counts.
        let axis = match active.last_element_bounds.map(|bounds| bounds.size) {
            Some(size) if size.width < size.height => Axis::Vertical,
            _ => Axis::Horizontal,
        };
        let layout = self.split.take().unwrap_or(Pane::Leaf(active.tile_id));
        self.split = with_new_pane(layout, active.tile_id, new, axis);
    }

    /// A shell on this computer in a new pane of the server's tab.
    pub fn open_local_beside(&mut self, cx: &mut Context<Self>) {
        self.tell_if_full(cx);
        if self.is_split_pending || !self.can_open_terminal() {
            return;
        }
        self.is_split_pending = true;
        self.open_local_terminal(cx);
    }

    /// Open a shell next to the pane with the keys.
    pub fn split_terminal(&mut self, cx: &mut Context<Self>) {
        self.tell_if_full(cx);
        // A held Cmd+D repeats before the first shell arrives.
        if self.is_split_pending || !self.can_open_terminal() {
            return;
        }
        self.is_split_pending = true;
        self.open_terminal(None, cx);
    }

    /// Show one terminal again. The others stay open as tabs.
    pub fn join_terminals(&mut self, cx: &mut Context<Self>) {
        if self.split.take().is_some() {
            self.is_terminal_focus_pending = true;
            cx.notify();
        }
    }

    /// The pane `step` places after the one with the keys.
    fn pane_after_active(&self, step: isize, cx: &App) -> Option<TileId> {
        self.split.as_ref()?.step(self.active_tile(cx)?, step)
    }

    pub fn swap_panes(&mut self, cx: &mut Context<Self>) {
        let (active, next) = (self.active_tile(cx), self.pane_after_active(1, cx));
        if let (Some(layout), Some(active), Some(next)) = (&mut self.split, active, next) {
            layout.swap(active, next);
            cx.notify();
        }
    }

    /// The terminal under a line in its host's colour. A shell on this computer gets none.
    fn with_host_line(&self, ix: usize, terminal: Entity<TerminalView>, cx: &App) -> AnyElement {
        let is_on_host = !self.is_local && self.is_server_terminal(ix, cx);
        let color = self.color.filter(|_| is_on_host);
        let Some(color) = color.and_then(theme::host_color) else {
            return terminal.into_any_element();
        };
        v_flex()
            .size_full()
            .child(div().flex_none().h(px(2.)).w_full().bg(color))
            .child(div().flex_1().min_h_0().child(terminal))
            .into_any_element()
    }

    /// A terminal that is in another pane changes places with the one here.
    fn drop_tab_on_pane(&mut self, tab: &DraggedTerminalTab, pane: TileId, cx: &mut Context<Self>) {
        if tab.session != cx.entity_id() {
            return;
        }
        // Gone if its shell exited mid-drag.
        let Some(ix) = self
            .terminals
            .iter()
            .position(|terminal| terminal.entity_id() == tab.terminal)
        else {
            return;
        };
        let dragged = self.terminals[ix].read(cx).tile_id;
        let Some(layout) = self.split.as_mut().filter(|l| l.tiles().contains(&pane)) else {
            return;
        };
        layout.swap(pane, dragged);
        self.active_terminal = ix;
        self.is_terminal_focus_pending = true;
        cx.notify();
    }

    /// The active terminal, or all the panes of a split.
    pub(crate) fn render_terminal_area(
        &self,
        active: &Entity<TerminalView>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(layout) = &self.split else {
            return self.with_host_line(self.active_terminal, active.clone(), cx);
        };
        let panes = layout
            .rects()
            .into_iter()
            .filter_map(|(pane, area)| self.render_pane(pane, area, cx));
        let borders = layout.borders().into_iter().enumerate();
        div()
            .relative()
            .size_full()
            .on_drag_move(cx.listener(|this, event, _, cx| {
                let dragged = dragged_border(event, cx);
                if let (Some(layout), Some((border, x, y))) = (&mut this.split, dragged) {
                    layout.move_border(border, x, y);
                    cx.notify();
                }
            }))
            .children(panes)
            .children(borders.map(|(ix, border)| render_border(ix, border)))
            .into_any_element()
    }

    /// A click in a pane gives it the keys, before the terminal itself sees the click.
    fn render_pane(&self, pane: TileId, area: Rect, cx: &Context<Self>) -> Option<AnyElement> {
        let ix = self.tab_of(pane, cx)?;
        let terminal = self.terminals.get(ix)?.clone();
        let accent = cx.theme().primary;
        // An overlay, not the pane itself: the terminal paints over the pane's background.
        let drop_target = div()
            .absolute()
            .inset_0()
            .drag_over::<DraggedTerminalTab>(move |style, _, _, cx| {
                style
                    .bg(cx.theme().drop_target.opacity(0.5))
                    .border_2()
                    .border_color(accent)
            })
            .on_drop(cx.listener(move |this, tab: &DraggedTerminalTab, _, cx| {
                this.drop_tab_on_pane(tab, pane, cx)
            }));
        let content = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .border_t_2()
            .border_color(match ix == self.active_terminal {
                true => accent,
                false => gpui::transparent_black(),
            })
            .capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
                if this.active_terminal != ix {
                    this.active_terminal = ix;
                    cx.notify();
                }
            }))
            .child(self.with_host_line(ix, terminal, cx))
            .when(cx.has_active_drag(), |el| el.child(drop_target));
        let placed = div()
            .absolute()
            .left(relative(area.x))
            .top(relative(area.y))
            .w(relative(area.width))
            .h(relative(area.height))
            .border_color(cx.theme().border)
            .when(area.x > 0., |el| el.border_l_1())
            .when(area.y > 0., |el| el.border_t_1())
            .child(content);
        Some(placed.into_any_element())
    }

    /// A terminal that is not on screen takes the pane with the keys.
    pub(crate) fn activate_terminal(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(target) = self.terminals.get(ix).map(|t| t.read(cx).tile_id) else {
            return;
        };
        if let (Some(active), Some(layout)) = (self.active_tile(cx), &mut self.split) {
            if !layout.tiles().contains(&target) {
                layout.swap(active, target);
            }
        }
        self.active_terminal = ix;
        self.tab_scroll.scroll_to_item(ix);
        self.is_terminal_focus_pending = true;
        cx.notify();
    }

    /// The next tab, or the previous one for -1, past the ends too.
    pub fn step_terminal(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.terminals.len() as isize;
        if count > 1 {
            let next = (self.active_terminal as isize + step).rem_euclid(count);
            self.activate_terminal(next as usize, cx);
        }
    }

    /// The next pane, or the previous one for -1, past the ends too.
    pub fn step_pane(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_after_active(step, cx) {
            self.show_tile(pane, cx);
        }
    }

    pub fn close_active_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab_or_session(self.active_terminal, window, cx);
    }

    /// The only terminal goes with its session.
    fn close_tab_or_session(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminals.len() > 1 {
            self.close_terminals_asking(vec![ix], window, cx);
        } else {
            cx.emit(ServerSessionEvent::CloseRequested);
        }
    }

    /// Close one tab. Dropping the view drops the last handle to its shell,
    /// which closes the channel. The last tab cannot be closed.
    fn close_terminal(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.terminals.len() < 2 || ix >= self.terminals.len() {
            return;
        }
        // The editor may have saved the file, so its size and date changed.
        if self.terminals[ix].read(cx).edited_file.is_some() {
            if let Some(browser) = &self.browser {
                browser.update(cx, |browser, cx| browser.list_session_pane_again(cx));
            }
        }
        let was_active = ix == self.active_terminal;
        let active = self.active_tile(cx);
        self.terminals.remove(ix);
        let split = self.split.take();
        self.set_open_panes(split, active, cx);
        // The focus went away with the closed view.
        if was_active {
            self.is_terminal_focus_pending = true;
        }
        cx.notify();
    }

    /// The program is gone already when its shell ended or the connection dropped.
    fn has_full_screen_program(&self, terminal: &Entity<TerminalView>, cx: &App) -> bool {
        let terminal = terminal.read(cx);
        // What runs in tmux goes on.
        let is_in_tmux = terminal.tmux.is_some_and(|tmux| tmux.is_inside());
        terminal.has_full_screen_program()
            && !is_in_tmux
            && (terminal.is_local || self.is_connected())
    }

    pub(crate) fn full_screen_count(&self, cx: &App) -> usize {
        self.terminals
            .iter()
            .filter(|terminal| self.has_full_screen_program(terminal, cx))
            .count()
    }

    /// A reconnect would cut off a running shell or a transfer.
    pub(crate) fn is_live(&self, cx: &App) -> bool {
        self.is_connected()
            && (!self.transfers.is_empty()
                || self
                    .terminals
                    .iter()
                    .any(|terminal| !terminal.read(cx).has_exited))
    }

    /// Close tabs the user asked to close, after one question when
    /// full-screen programs would stop.
    fn close_terminals_asking(
        &mut self,
        indexes: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The last tab stays, see `close_terminal`.
        if self.terminals.len() < 2 {
            return;
        }
        let closing: Vec<_> = indexes
            .iter()
            .filter_map(|&ix| self.terminals.get(ix).cloned())
            .collect();
        let programs = closing
            .iter()
            .filter(|terminal| self.has_full_screen_program(terminal, cx))
            .count();
        let (title, note) = match indexes.as_slice() {
            [ix] => {
                let label = self.tab_label(*ix, cx);
                let note = running_work_note(0, programs, Some(&label), Closing::Terminal);
                (tr("Close terminal?"), note)
            }
            _ => (
                tr("Close terminals?"),
                running_work_note(0, programs, None, Closing::Terminals),
            ),
        };
        let Some(message) = note else {
            for terminal in &closing {
                self.close_terminal_view(terminal, cx);
            }
            return;
        };
        let question = Question {
            title: title.into(),
            message: message.into(),
            preview: None,
            confirm_label: tr("Close").into(),
            is_danger: true,
        };
        let closing: Vec<_> = closing.iter().map(Entity::downgrade).collect();
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| {
                for terminal in closing.iter().filter_map(|terminal| terminal.upgrade()) {
                    this.close_terminal_view(&terminal, cx);
                }
            })
            .ok();
        });
    }

    fn close_terminal_view(&mut self, terminal: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let ix = self
            .terminals
            .iter()
            .position(|candidate| candidate == terminal);
        if let Some(ix) = ix {
            self.close_terminal(ix, cx);
        }
    }

    fn tab_menu_items(&self, ix: usize, cx: &Context<Self>) -> Vec<ContextMenuItem> {
        let count = self.terminals.len();
        let is_local_tab = !self.is_local
            && self
                .terminals
                .get(ix)
                .is_some_and(|terminal| terminal.read(cx).is_local);
        let item = |id: &'static str,
                    label: &'static str,
                    run: fn(
            &mut ServerSession,
            usize,
            &mut Window,
            &mut Context<ServerSession>,
        )| {
            let this = cx.weak_entity();
            ContextMenuItem::new(id, label, move |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.tab_menu = None;
                    run(this, ix, window, cx);
                    cx.notify();
                })
                .ok();
            })
        };
        let mut items = vec![item("tab-rename", tr("Rename"), |this, ix, window, cx| {
            this.start_tab_rename(ix, window, cx)
        })];
        if self.can_open_terminal() {
            items.push(if is_local_tab {
                item("tab-duplicate", tr("Duplicate"), |this, _, _, cx| {
                    this.open_local_terminal(cx)
                })
            } else {
                item("tab-duplicate", tr("Duplicate"), |this, _, _, cx| {
                    this.open_extra_terminal(cx)
                })
            });
        }
        if !self.is_local && !is_local_tab {
            items.push(item("tab-reconnect", tr("Reconnect"), |_, _, _, cx| {
                cx.emit(ServerSessionEvent::ReconnectRequested)
            }));
        }
        // The shortcut closes the tab in front, which may be another one.
        let close_keys = keymap::label("tabs.close_terminal", cx);
        let close = item("tab-close", tr("Close"), Self::close_tab_or_session);
        items.push(close.bound_shortcut(close_keys.filter(|_| ix == self.active_terminal)));
        if count > 1 {
            items.push(item(
                "tab-close-others",
                tr("Close others"),
                |this, ix, window, cx| {
                    let others = (0..this.terminals.len()).rev().filter(|&other| other != ix);
                    this.close_terminals_asking(others.collect(), window, cx);
                },
            ));
        }
        if ix + 1 < count {
            items.push(item(
                "tab-close-right",
                tr("Close to the right"),
                |this, ix, window, cx| {
                    let right = (ix + 1..this.terminals.len()).rev();
                    this.close_terminals_asking(right.collect(), window, cx);
                },
            ));
        }
        items
    }

    /// The user left a shell (`exit`, Ctrl+D). Its tab closes, the session
    /// stays. The only shell is kept on screen with its last output.
    fn close_exited_terminal(&mut self, terminal: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(ix) = self
            .terminals
            .iter()
            .position(|candidate| candidate == terminal)
        else {
            return;
        };
        // A local tab is only its shells: when the last one ends, so does the tab.
        if self.is_local && self.terminals.len() == 1 {
            cx.emit(ServerSessionEvent::CloseRequested);
            return;
        }
        self.close_terminal(ix, cx);
    }

    /// Hide or show the file panes. Hidden, the terminal fills the tab.
    pub fn toggle_sftp_pane(&mut self, cx: &mut Context<Self>) {
        self.is_sftp_hidden = !self.is_sftp_hidden;
        // A focused file pane may have just left the screen.
        self.is_terminal_focus_pending = true;
        cx.notify();
    }

    /// Saved, and applies to every session, like the second file pane.
    pub fn toggle_server_panel(&mut self, cx: &mut Context<Self>) {
        let is_shown = !Preferences::is_server_panel_shown(cx);
        Preferences::update(cx, |prefs| prefs.is_server_panel_shown = is_shown);
        // Clicking the header took the keys from the terminal.
        self.is_terminal_focus_pending = true;
        cx.notify();
    }

    /// The server panel on its Tools tab, with the list of `tool`.
    pub(crate) fn show_server_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.server_panel
            .update(cx, |panel, cx| panel.show_tool(tool, cx));
        if !Preferences::is_server_panel_shown(cx) {
            self.toggle_server_panel(cx);
        }
    }

    pub(crate) fn server_tools(&self, cx: &App) -> Entity<ServerTools> {
        self.server_panel.read(cx).tools.clone()
    }

    /// Show or hide the second file pane, the one with this computer or
    /// another server. The choice is saved and applies to every session.
    pub fn toggle_second_pane(&mut self, cx: &mut Context<Self>) {
        let is_shown = !self.is_second_pane_visible(cx);
        Preferences::update(cx, |prefs| prefs.is_second_pane_shown = is_shown);
        if is_shown {
            self.is_sftp_hidden = false;
        }
        // Clicking the header took the keys from the terminal.
        self.is_terminal_focus_pending = true;
        self.repaint_files(cx);
    }

    /// With all the file panes hidden the second one is hidden too, whatever
    /// the saved choice.
    fn is_second_pane_visible(&self, cx: &App) -> bool {
        Preferences::is_second_pane_shown(cx) && !self.is_sftp_hidden
    }

    /// Put the terminal under the files or next to them. Saved, like the
    /// second pane.
    pub fn set_terminal_position(&mut self, position: TerminalPosition, cx: &mut Context<Self>) {
        if Preferences::terminal_position(cx) == position {
            return;
        }
        Preferences::update(cx, |prefs| prefs.terminal_position = position);
        // Clicking the header took the keys from the terminal.
        self.is_terminal_focus_pending = true;
        self.repaint_files(cx);
    }

    /// The browser lays its panes out from the preferences, which notify
    /// nobody, so it is told to draw again.
    pub(crate) fn repaint_files(&mut self, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            browser.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    /// Only the terminals on screen take snapshots: none while another app tab is in front.
    pub(crate) fn set_in_front(&self, is_front: bool, cx: &mut App) {
        let panes = self.split.as_ref().map(Pane::tiles).unwrap_or_default();
        for (ix, terminal) in self.terminals.iter().enumerate() {
            terminal.update(cx, |view, _| {
                let is_on_screen = ix == self.active_terminal || panes.contains(&view.tile_id);
                view.set_visible(is_front && is_on_screen)
            });
        }
    }

    /// Tabs change from places that have no `Window` (a shell exiting, an
    /// async open), so the focus is moved here, on the next render.
    pub(crate) fn focus_terminal_if_pending(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_terminal_focus_pending && !self.is_terminal_focus_offered {
            return;
        }
        // Every tab switch asks for the focus, so this is where hidden tabs are told.
        self.set_in_front(true, cx);
        // A dialog on top keeps the keyboard; the focus is given once it closes.
        if window.has_active_dialog(cx) {
            return;
        }
        let is_asked = std::mem::take(&mut self.is_terminal_focus_pending);
        self.is_terminal_focus_offered = false;
        // What is typed into an open file or a field must not go to the shell.
        if !is_asked && self.has_keys_elsewhere(window, cx) {
            return;
        }
        if let Some(terminal) = self.active_terminal() {
            terminal.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    fn has_keys_elsewhere(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is_in_files = |browser: &Entity<SftpBrowser>| browser.read(cx).has_focus(window, cx);
        self.browser.as_ref().is_some_and(is_in_files) || window.has_focused_input(cx)
    }

    /// Only once connected: until then the window's title row stays bare.
    pub(crate) fn has_header(&self) -> bool {
        !self.is_local && self.active_terminal().is_some()
    }

    /// The title row of a connected session: which server this is, what runs in
    /// the background, and how the files and the terminal are laid out.
    /// With little `room` the names of the file toggles go, then the address.
    pub(crate) fn render_session_header(&self, room: f32, cx: &Context<Self>) -> AnyElement {
        let is_narrow = room < 600.;
        let conn = &self.conn_info;
        // A live connection is told once: here only without the status bar.
        let is_state_shown = !self.is_connected() || self.status_bar_texts(cx).is_none();
        // Running transfers show in the strip under the files; with the files
        // hidden the pills here are their only sign.
        let task_pills = self
            .is_sftp_hidden
            .then(|| self.render_task_pills(false, cx))
            .flatten();
        // On a narrow window the address goes first, then the name and the
        // running tasks; the switches on the right always stay whole.
        let identity = crate::ui::window_chrome::drag_region("session-title-drag")
            .min_w(rems_from_px(22.))
            .flex()
            .items_center()
            .gap(rems_from_px(10.))
            .overflow_hidden()
            .children(
                self.color
                    .and_then(theme::host_color)
                    .map(crate::ui::host_color::mark),
            )
            .child(crate::ui::host_icon::host_icon(
                self.os.as_deref(),
                false,
                cx.theme().background,
                22.,
            ))
            .child(
                div()
                    .flex_shrink(1.)
                    .min_w(rems_from_px(48.))
                    .truncate()
                    .text_size(rems_from_px(15.))
                    .font_semibold()
                    .text_color(cx.theme().foreground)
                    .child(conn.display_name().to_string()),
            )
            .when(room >= 460., |el| {
                el.child(
                    crate::ui::servers_view::address_line(&conn.username, &conn.host, conn.port)
                        // The address gives way first: the name says which server this is.
                        .flex_shrink(100.),
                )
            })
            .children(
                is_state_shown.then(|| self.render_connection_state(cx).ml(rems_from_px(6.))),
            );
        h_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(rems_from_px(10.))
            .items_center()
            .child(identity)
            .children(self.render_forward_chip(false, cx))
            .children(task_pills.map(|pills| {
                div()
                    .flex_shrink(1.)
                    .min_w_0()
                    .overflow_hidden()
                    .child(pills)
            }))
            .child(
                h_flex()
                    .flex_none()
                    .gap(rems_from_px(8.))
                    .items_center()
                    .child(
                        segmented()
                            .child(self.render_sftp_toggle(is_narrow, cx))
                            .children(
                                (!self.is_sftp_hidden)
                                    .then(|| self.render_second_pane_toggle(is_narrow, cx)),
                            ),
                    )
                    // Without the files there is nothing to lay out.
                    .children((!self.is_sftp_hidden).then(|| self.render_layout_switch(cx)))
                    .child(self.render_server_panel_toggle(cx)),
            )
            .into_any_element()
    }

    /// What the title row has on its right, for the tab bar: with the tabs
    /// along the top a session has no title row.
    /// `room` is the window's width.
    pub(crate) fn render_tab_bar_controls(&self, room: f32, cx: &Context<Self>) -> AnyElement {
        // The tabs need the width more than the layout of the files does.
        let has_layout = !self.is_sftp_hidden && room >= 1000.;
        let task_pills = self
            .is_sftp_hidden
            .then(|| self.render_task_pills(true, cx))
            .flatten();
        let forwards = (!self.forwards.is_empty())
            .then(|| self.render_forward_chip(true, cx))
            .flatten();
        h_flex()
            .flex_none()
            .gap(rems_from_px(4.))
            .items_center()
            .children(task_pills)
            .children(forwards)
            .child(self.render_sftp_toggle(room < 1280., cx))
            .children(has_layout.then(|| self.render_second_pane_toggle(true, cx)))
            .children(has_layout.then(|| self.render_layout_switch(cx)))
            .child(self.render_server_panel_toggle(cx))
            .into_any_element()
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.disconnected.is_none() && self.reconnecting.is_none()
    }

    /// What the header and the status bar say about the connection. Green is
    /// kept for a live connection.
    fn connection_state(&self, cx: &App) -> (&'static str, gpui::Hsla) {
        if self.disconnected.is_some() {
            (tr("Disconnected"), cx.theme().danger)
        } else if self.reconnecting.is_some() {
            (tr("Reconnecting"), theme::text_dim())
        } else {
            (tr("Connected"), theme::status_online())
        }
    }

    fn render_connection_state(&self, cx: &App) -> gpui::Div {
        let (label, color) = self.connection_state(cx);
        h_flex()
            .flex_none()
            .gap(rems_from_px(7.))
            .items_center()
            .text_size(rems_from_px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(color)
            .when(self.is_connected(), |el| {
                el.child(crate::ui::servers_view::online_dot())
            })
            .child(label)
    }

    /// The transfer speeds and the terminal's size, each only while it is
    /// known. `None` with neither: then there is no status bar.
    fn status_bar_texts(&self, cx: &App) -> Option<(Option<String>, Option<String>)> {
        let grid_size = self
            .active_terminal()
            .and_then(|terminal| terminal.read(cx).grid_size())
            .map(|(rows, columns)| format!("{columns}\u{d7}{rows}"));
        let speeds = self.transfer_speeds_text();
        (grid_size.is_some() || speeds.is_some()).then_some((speeds, grid_size))
    }

    /// The bottom line of a server session: the connection, the transfer
    /// speeds and the terminal's size.
    pub(crate) fn render_status_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        // The connection alone is in the header.
        let (speeds, grid_size) = self.status_bar_texts(cx)?;
        let mono = |text: String| {
            div()
                .font_family(theme::mono_font())
                .text_size(rems_from_px(11.))
                .text_color(crate::theme::muted_gray())
                .child(text)
        };
        Some(
            h_flex()
                .h(rems_from_px(theme::statusbar_height()))
                .flex_none()
                .pl(rems_from_px(20.))
                .pr(rems_from_px(14.))
                .gap(rems_from_px(14.))
                .items_center()
                .bg(theme::statusbar_background())
                .border_t(rems_from_px(theme::border_width()))
                .border_color(theme::statusbar_border())
                .whitespace_nowrap()
                .child(self.render_connection_state(cx))
                .child(div().flex_1())
                .children(speeds.map(mono))
                .children(grid_size.map(mono))
                .into_any_element(),
        )
    }

    /// The terminal's tab strip; the terminal block under it paints the pane.
    fn render_terminal_strip(&self, cx: &Context<Self>) -> AnyElement {
        h_flex()
            .h(rems_from_px(theme::tabbar_height()))
            .flex_none()
            .min_w_0()
            .bg(theme::tabbar_background())
            .px(rems_from_px(12.))
            .items_center()
            .child(self.render_terminal_tabs(cx))
            .into_any_element()
    }

    /// The terminal tabs and the "+" button.
    pub(crate) fn render_terminal_tabs(&self, cx: &Context<Self>) -> AnyElement {
        // Scrolls sideways when the terminal sits narrow next to the files.
        let mut strip = h_flex()
            .id("terminal-tab-strip")
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .gap(rems_from_px(2.))
            .items_center();
        for ix in 0..self.terminals.len() {
            strip = strip.child(self.render_terminal_tab(ix, cx));
        }
        if let Some((ix, position)) = self.tab_menu {
            strip = strip.child(ContextMenu::new(
                "terminal-tab-menu",
                position,
                gpui::Anchor::TopLeft,
                cx.listener(|this, _, _, cx| {
                    this.tab_menu = None;
                    cx.notify();
                }),
                self.tab_menu_items(ix, cx),
            ));
        }
        if self.can_open_terminal() {
            strip = strip.child(
                header_button("terminal-tab-add")
                    // The strip scrolls and would clip a corner badge, so
                    // the key takes the place of the "+" instead.
                    .map(|el| {
                        let hint = shortcut_hints::key("tabs.new_terminal", cx);
                        if let Some(hint) = hint.filter(|_| shortcut_hints::is_shown(cx)) {
                            el.child(shortcut_hints::badge(hint))
                        } else {
                            el.child(Icon::new(IconName::Plus).size(rems_from_px(12.)))
                        }
                    })
                    .tooltip(|window, cx| {
                        Tooltip::new(keymap::with_label(
                            tr("New terminal"),
                            "tabs.new_terminal",
                            cx,
                        ))
                        .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.open_extra_terminal(cx))),
            );
            if !self.is_local && Preferences::is_local_terminal_shown(cx) {
                strip = strip.child(
                    header_button("terminal-tab-local")
                        .map(|el| {
                            let hint = shortcut_hints::key("tabs.local_beside", cx);
                            if let Some(hint) = hint.filter(|_| shortcut_hints::is_shown(cx)) {
                                el.child(shortcut_hints::badge(hint))
                            } else {
                                el.child(local_icon().size(rems_from_px(13.)))
                            }
                        })
                        .tooltip(|window, cx| {
                            Tooltip::new(keymap::with_label(
                                tr("Local terminal beside"),
                                "tabs.local_beside",
                                cx,
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.open_local_beside(cx))),
                );
            }
        }
        strip.into_any_element()
    }

    /// The user's name for the tab, else what it was opened for, else the program's title,
    /// else its kind.
    pub(crate) fn tab_label(&self, ix: usize, cx: &App) -> String {
        let Some(terminal) = self.terminals.get(ix).map(|terminal| terminal.read(cx)) else {
            return String::new();
        };
        if let Some(title) = &terminal.title {
            return title.clone();
        }
        if let Some(label) = &terminal.startup_label {
            return label.clone();
        }
        if let Some(title) = &terminal.program_title {
            return title.clone();
        }
        let kind = if terminal.is_local && !self.is_local {
            tr("Local")
        } else {
            tr("Terminal")
        };
        if self.terminals.len() > 1 {
            format!("{kind} {}", ix + 1)
        } else {
            kind.to_string()
        }
    }

    fn tab_icon(&self, ix: usize, is_active: bool, cx: &App) -> Icon {
        let Some(terminal) = self.terminals.get(ix).map(|terminal| terminal.read(cx)) else {
            return terminal_icon();
        };
        let icon = if terminal.edited_file.is_some() {
            Icon::empty().path("icons/pen-line.svg")
        } else if terminal.is_local && !self.is_local {
            local_icon()
        } else {
            terminal_icon()
        };
        let color = if is_active {
            theme::status_online()
        } else {
            theme::text_dim()
        };
        let (icon, color) = match terminal.shown_command_status() {
            None => (icon, color),
            Some(CommandStatus::Running) => (
                Icon::empty().path("icons/circle-dashed.svg"),
                theme::accent(),
            ),
            Some(CommandStatus::Done) => (
                Icon::empty().path("icons/circle-check.svg"),
                theme::status_online(),
            ),
            Some(CommandStatus::Failed) => {
                (Icon::empty().path("icons/circle-x.svg"), cx.theme().danger)
            }
        };
        icon.size(rems_from_px(13.)).text_color(color)
    }

    fn render_terminal_tab(&self, ix: usize, cx: &Context<Self>) -> AnyElement {
        let is_active = ix == self.active_terminal;
        let is_closable = self.terminals.len() > 1;
        let rename_input = self.tab_rename.as_ref().and_then(|(terminal, input)| {
            (self.terminals.get(ix) == Some(terminal)).then(|| input.clone())
        });
        let label = self.tab_label(ix, cx);
        let group: SharedString = format!("terminal-tab-{ix}").into();

        let tab = h_flex()
            .id(("terminal-tab", ix))
            .group(group.clone())
            .h(rems_from_px(24.))
            .pl(rems_from_px(8.))
            .pr(rems_from_px(if is_closable { 4. } else { 10. }))
            .gap(rems_from_px(6.))
            .items_center()
            .rounded(rems_from_px(theme::row_radius()))
            .text_size(rems_from_px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.tab_menu = Some((ix, event.position));
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.close_terminals_asking(vec![ix], window, cx)
                }),
            )
            .child(self.tab_icon(ix, is_active, cx))
            .map(|el| {
                let (text, fill, hover) = theme::tab_colors(is_active);
                el.bg(fill).text_color(text).hover(move |s| s.bg(hover))
            });

        let tab = match rename_input {
            Some(input) => tab.child(self.render_tab_rename_field(&input, cx)),
            None => self.with_tab_label(tab, ix, label, cx),
        };
        let (has_unseen_bell, has_unseen_output) = self
            .terminals
            .get(ix)
            .map(|terminal| terminal.read(cx))
            .map_or((false, false), |view| {
                (view.has_unseen_bell, view.unseen.has_unseen)
            });
        tab.when(has_unseen_bell || has_unseen_output, |el| {
            // Fainter for plain output: a bell asks for a look.
            el.child(unseen_dot().when(!has_unseen_bell, |dot| dot.opacity(0.5)))
        })
        .when(is_closable, |el| {
            el.child(self.render_tab_close(ix, is_active, group, cx))
        })
        .into_any_element()
    }

    fn with_tab_label(
        &self,
        tab: gpui::Stateful<gpui::Div>,
        ix: usize,
        label: String,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let tooltip = self
            .terminals
            .get(ix)
            .and_then(|terminal| terminal.read(cx).edited_file.clone())
            .or_else(|| {
                self.split
                    .as_ref()
                    .map(|_| tr("Drag onto a pane to move it").to_string())
            })
            .unwrap_or_else(|| tr("Double-click to rename").to_string());
        let drag_preview = TabDragPreview {
            icon: self.tab_icon(ix, true, cx),
            label: label.clone().into(),
        };
        tab.cursor_pointer()
            .tab_button()
            .tooltip(controls::long_tooltip(tooltip))
            .when_some(
                self.terminals.get(ix).filter(|_| self.terminals.len() > 1),
                |el, terminal| {
                    el.on_drag(
                        DraggedTerminalTab {
                            session: cx.entity_id(),
                            terminal: terminal.entity_id(),
                        },
                        move |_, _, _, cx| cx.new(|_| drag_preview.clone()),
                    )
                },
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    this.start_tab_rename(ix, window, cx);
                } else {
                    this.activate_terminal(ix, cx);
                }
            }))
            .child(div().max_w(rems_from_px(160.)).truncate().child(label))
    }

    /// Sits where the label was, in the same font and as wide as the text, so
    /// the tab does not jump when editing starts.
    fn render_tab_rename_field(
        &self,
        input: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        // Measured, as the UI font is proportional. A spare wide letter and the
        // cursor's few pixels: a typed letter must fit before the field widens,
        // or the field scrolls and hides the first letter.
        let text_system = cx.text_system();
        let font_id = text_system.resolve_font(&gpui::font(theme::ui_font()));
        let text_width: f32 = input
            .read(cx)
            .value()
            .chars()
            .chain(['W'])
            .map(|ch| f32::from(text_system.layout_width(font_id, px(12.), ch)))
            .sum();
        let width = (text_width + 4.).clamp(30., 160.);
        div()
            .w(rems_from_px(width))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.tab_rename = None;
                    this.is_terminal_focus_pending = true;
                    cx.notify();
                }
            }))
            .child(
                Input::new(input)
                    .xsmall()
                    .appearance(false)
                    .px_0()
                    .text_size(rems_from_px(12.)),
            )
    }

    /// Shown on the active tab and on hover, so the strip stays calm.
    fn render_tab_close(
        &self,
        ix: usize,
        is_active: bool,
        group: SharedString,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let fg = cx.theme().foreground;
        div()
            .id(("terminal-tab-close", ix))
            .size(rems_from_px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(theme::row_radius()))
            .text_color(theme::text_dim())
            .when(!is_active, |el| {
                el.invisible().group_hover(group, |s| s.visible())
            })
            .hover(move |s| s.bg(theme::element_hover()).text_color(fg))
            // Mouse-down, not click: it must not reach the tab under it, which
            // would activate the tab being closed.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_terminals_asking(vec![ix], window, cx);
                }),
            )
            .child(Icon::empty().path("icons/x.svg").size(rems_from_px(11.)))
    }

    fn start_tab_rename(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.terminals.get(ix).cloned() else {
            return;
        };
        let label = self.tab_label(ix, cx);
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_value(label.clone(), window, cx);
            state.select_all(window, cx);
            state.focus(window, cx);
        });
        cx.subscribe(&input, move |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.finish_tab_rename(&label, cx);
                this.is_terminal_focus_pending = true;
            }
            // A click elsewhere keeps the new name, as in Finder.
            InputEvent::Blur => this.finish_tab_rename(&label, cx),
            // The field grows with the text.
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        self.tab_rename = Some((terminal, input));
        cx.notify();
    }

    /// An empty name goes back to the default label. Leaving `old_label` as it was is no
    /// rename: it would pin a program's title to the tab.
    fn finish_tab_rename(&mut self, old_label: &str, cx: &mut Context<Self>) {
        let Some((terminal, input)) = self.tab_rename.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_string();
        if name != old_label {
            terminal.update(cx, |view, _| {
                view.title = (!name.is_empty()).then_some(name)
            });
        }
        cx.notify();
    }

    pub(crate) fn render_sftp_toggle(&self, is_narrow: bool, cx: &Context<Self>) -> AnyElement {
        toggle_button("sftp-toggle", !self.is_sftp_hidden, cx)
            .h(rems_from_px(SEGMENT_ITEM_HEIGHT))
            .relative()
            .child(
                Icon::empty()
                    .path("icons/folder-open.svg")
                    .size(rems_from_px(14.)),
            )
            .when(!is_narrow, |el| el.child(tr("Files")))
            .when_some(
                shortcut_hints::key("tabs.toggle_files", cx)
                    .filter(|_| shortcut_hints::is_shown(cx)),
                |el, hint| el.child(shortcut_hints::corner_badge(hint)),
            )
            .tooltip(|window, cx| {
                Tooltip::new(keymap::with_label(
                    tr("Show or hide the file panes"),
                    "tabs.toggle_files",
                    cx,
                ))
                .build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sftp_pane(cx)))
            .into_any_element()
    }

    pub(crate) fn render_server_panel_toggle(&self, cx: &Context<Self>) -> AnyElement {
        toggle_button(
            "server-panel-toggle",
            Preferences::is_server_panel_shown(cx),
            cx,
        )
        .relative()
        .px(rems_from_px(5.))
        .child(
            Icon::empty()
                .path("icons/panel-right.svg")
                .size(rems_from_px(15.)),
        )
        .when_some(
            shortcut_hints::key("tabs.server_panel", cx).filter(|_| shortcut_hints::is_shown(cx)),
            |el, hint| el.child(shortcut_hints::corner_badge(hint)),
        )
        .tooltip(|window, cx| {
            Tooltip::new(keymap::with_label(
                tr("Server panel"),
                "tabs.server_panel",
                cx,
            ))
            .build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| this.toggle_server_panel(cx)))
        .into_any_element()
    }

    /// Not named "Local": the pane starts with this computer and can show any server.
    pub(crate) fn render_second_pane_toggle(
        &self,
        is_narrow: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_shown = self.is_second_pane_visible(cx);
        let peer_name = self
            .browser
            .as_ref()
            .and_then(|browser| browser.read(cx).left_source_name());
        let (icon, label): (&'static str, SharedString) = match peer_name {
            Some(name) => ("icons/server.svg", name.into()),
            None => ("icons/columns-2.svg", tr("Second pane").into()),
        };
        toggle_button("second-pane-toggle", is_shown, cx)
            .h(rems_from_px(SEGMENT_ITEM_HEIGHT))
            .child(Icon::empty().path(icon).size(rems_from_px(14.)))
            .when(!is_narrow, |el| {
                el.child(div().max_w(rems_from_px(140.)).truncate().child(label))
            })
            .tooltip(|window, cx| {
                Tooltip::new(tr("Second file pane: this computer or another server"))
                    .build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_second_pane(cx)))
            .into_any_element()
    }

    /// Two icons: terminal under the files, or terminal next to them.
    pub(crate) fn render_layout_switch(&self, cx: &Context<Self>) -> AnyElement {
        let position = Preferences::terminal_position(cx);
        let option = |id: &'static str, value: TerminalPosition, icon: &'static str, tip| {
            let is_active = position == value;
            div()
                .id(id)
                .tab_button()
                .h(rems_from_px(SEGMENT_ITEM_HEIGHT))
                .w(rems_from_px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(rems_from_px(theme::row_radius()))
                .cursor_pointer()
                .text_color(if is_active {
                    cx.theme().foreground
                } else {
                    theme::text_dim()
                })
                .when(is_active, controls::raised)
                .when(!is_active, |el| el.hover(|s| s.bg(theme::row_hover())))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(Icon::empty().path(icon).size(rems_from_px(15.)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_terminal_position(value, cx)))
        };
        segmented()
            .child(option(
                "layout-terminal-below",
                TerminalPosition::Below,
                "icons/terminal-below.svg",
                tr("Terminal below the files"),
            ))
            .child(option(
                "layout-terminal-beside",
                TerminalPosition::Beside,
                "icons/terminal-beside.svg",
                tr("Terminal beside the files"),
            ))
            .into_any_element()
    }
}

/// A dragged tab looks like the active tab, lifted off the strip.
#[derive(Clone)]
struct TabDragPreview {
    icon: Icon,
    label: SharedString,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn outside the app's root, so the font is not inherited.
        h_flex()
            .h(rems_from_px(24.))
            .pl(rems_from_px(8.))
            .pr(rems_from_px(4.))
            .gap(rems_from_px(6.))
            .items_center()
            .map(crate::ui::float_chrome)
            .rounded(rems_from_px(theme::row_radius()))
            .font_family(theme::ui_font())
            .text_size(rems_from_px(13.))
            .text_color(cx.theme().foreground)
            .child(self.icon.clone())
            .child(
                div()
                    .max_w(rems_from_px(160.))
                    .truncate()
                    .child(self.label.clone()),
            )
            // Only a closable tab can be dragged, and its close button shows.
            .child(
                div()
                    .size(rems_from_px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme::text_dim())
                    .child(Icon::empty().path("icons/x.svg").size(rems_from_px(11.))),
            )
    }
}

/// This computer, as the file panes show it.
fn local_icon() -> Icon {
    Icon::empty().path(if cfg!(target_os = "macos") {
        "icons/laptop.svg"
    } else {
        "icons/monitor.svg"
    })
}

fn terminal_icon() -> Icon {
    Icon::empty()
        .path("icons/square-terminal.svg")
        .size(rems_from_px(14.))
        .text_color(theme::status_online())
}

/// A small flat button sized for the session and terminal headers.
pub(crate) fn header_button(id: impl Into<gpui::ElementId>) -> gpui::Stateful<gpui::Div> {
    header_button_base(id)
        .hover(|s| s.bg(theme::row_hover()))
        .active(|s| s.bg(theme::element_active()))
}

// No hover style, so a caller can pick its own: GPUI allows one per element.
fn header_button_base(id: impl Into<gpui::ElementId>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .tab_button()
        .flex()
        .items_center()
        .h(controls::button_height())
        .px(rems_from_px(8.))
        .rounded(rems_from_px(theme::row_radius()))
        .text_size(rems_from_px(13.))
        .text_color(crate::theme::muted_gray())
        .cursor_pointer()
}

/// A header button that stays pressed while what it shows is on screen.
fn toggle_button(
    id: &'static str,
    is_on: bool,
    cx: &Context<ServerSession>,
) -> gpui::Stateful<gpui::Div> {
    let button = header_button_base(id).gap(rems_from_px(6.));
    if is_on {
        return button
            .bg(theme::row_selected())
            .text_color(cx.theme().foreground)
            .hover(|s| s.bg(theme::row_selected_hover()))
            .active(|s| s.bg(theme::element_active()));
    }
    button
        .hover(|s| s.bg(theme::row_hover()))
        .active(|s| s.bg(theme::element_active()))
}

/// A flat track that holds toggles side by side, like a segmented control.
fn segmented() -> gpui::Div {
    h_flex()
        .flex_none()
        .p(rems_from_px(2.))
        .gap(rems_from_px(2.))
        .rounded(rems_from_px(theme::control_radius()))
        .bg(theme::field())
}

/// A password with a control character in it would press other keys too.
fn fillable_password(credential: &AuthCredential) -> Option<&str> {
    let AuthCredential::Password(password) = credential else {
        return None;
    };
    let is_fillable = !password.is_empty() && !password.chars().any(char::is_control);
    is_fillable.then_some(password.as_str())
}

/// The password as typed at a prompt, with Enter.
fn password_line(password: &str) -> Vec<u8> {
    // The exact size: growing would leave a copy behind.
    let mut line = Vec::with_capacity(password.len() + 1);
    line.extend_from_slice(password.as_bytes());
    line.push(b'\r');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_work_is_told_in_whole_sentences() {
        assert_eq!(running_work_note(0, 0, None, Closing::App), None);
        assert_eq!(
            running_work_note(1, 0, Some("web"), Closing::Tab).as_deref(),
            Some("1 transfer still running in web. Closing the tab stops it.")
        );
        assert_eq!(
            running_work_note(0, 2, None, Closing::App).as_deref(),
            Some("2 full-screen programs still running. Quitting stops them.")
        );
        assert_eq!(
            running_work_note(1, 1, Some("web"), Closing::Host).as_deref(),
            Some(
                "1 transfer and 1 full-screen program still running in web. \
                 Deleting the host stops them."
            )
        );
        assert_eq!(paused_note(0), None);
        assert_eq!(
            paused_note(1).as_deref(),
            Some("1 paused transfer cannot be resumed afterwards.")
        );
    }

    fn ids<const N: usize>() -> [TileId; N] {
        std::array::from_fn(|_| TileId::next())
    }

    /// `a` on the left, `b` over `c` on the right.
    fn three_panes([a, b, c]: [TileId; 3]) -> Pane {
        let mut layout = Pane::Leaf(a);
        layout.split(a, b, Axis::Horizontal);
        layout.split(b, c, Axis::Vertical);
        layout
    }

    #[test]
    fn a_closed_pane_gives_its_room_and_keys_to_its_neighbour() {
        let [a, b, c, d] = ids();
        let split = Some(three_panes([a, b, c]));
        // Tab `d` is not on screen: the panes and the keys stay where they are.
        assert_eq!(
            panes_left(split.clone(), Some(b), 2, &[a, b, c]),
            (split.clone(), 1)
        );
        let (left, active) = panes_left(split.clone(), Some(c), 3, &[d, a, b]);
        assert_eq!((left.unwrap().tiles(), active), (vec![a, b], 2));
        // Another pane has the keys and keeps them.
        let (left, active) = panes_left(split.clone(), Some(c), 3, &[d, b, c]);
        assert_eq!((left.unwrap().tiles(), active), (vec![b, c], 2));
        // One pane left is no split.
        assert_eq!(panes_left(split, Some(b), 2, &[d, a]), (None, 1));
    }

    #[test]
    fn every_split_leaves_panes_of_a_useful_size() {
        let panes: [TileId; MAX_TERMINALS] = ids();
        let two = with_new_pane(Pane::Leaf(panes[0]), panes[0], panes[1], Axis::Vertical).unwrap();
        assert!(
            two.rects().iter().all(|(_, area)| area.width == 1.),
            "one above the other"
        );

        let mut layout = two;
        for pair in panes.windows(2).skip(1) {
            layout = with_new_pane(layout, pair[0], pair[1], Axis::Horizontal).unwrap();
        }
        assert_eq!(layout.tiles(), panes);
        for (_, area) in layout.rects() {
            assert!(area.width > 0.3 && area.height > 0.3, "{area:?}");
        }
    }

    #[test]
    fn a_reconnect_keeps_the_panes_whose_shell_came_back() {
        let [a, b, c, local] = ids();
        let mut layout = three_panes([a, b, c]);
        layout.split(c, local, Axis::Horizontal);
        let split = Some(layout);
        // The same places as before the connection dropped, in the same shape.
        assert_eq!(
            panes_left(split.clone(), Some(c), 2, &[a, b, c, local]),
            (split.clone(), 2)
        );
        // The server reopened one shell only.
        let (left, active) = panes_left(split, Some(c), 2, &[a, local]);
        assert_eq!((left.unwrap().tiles(), active), (vec![a, local], 1));
    }

    #[test]
    fn the_grid_gives_the_panes_back() {
        let [a, b, c, d] = ids();
        let split = Some(three_panes([a, b, c]));
        // The grid had the keys in the last tab.
        assert_eq!(
            panes_left(split.clone(), Some(c), 3, &[a, b, c, d]),
            (split.clone(), 2)
        );
        // Everything it showed is gone.
        assert_eq!(panes_left(split.clone(), Some(c), 5, &[d]), (None, 0));
        assert_eq!(panes_left(split, Some(c), 0, &[]), (None, 0));
    }

    #[test]
    fn without_panes_the_same_shell_stays_active() {
        let [a, b, c] = ids();
        // Tabs a b [c], close a.
        assert_eq!(panes_left(None, Some(c), 2, &[b, c]), (None, 1));
        assert_eq!(panes_left(None, Some(a), 0, &[a, b]), (None, 0));
        // The active one closes: the tab that took its place, or the new last one.
        assert_eq!(panes_left(None, Some(b), 1, &[a, c]), (None, 1));
        assert_eq!(panes_left(None, Some(c), 2, &[a, b]), (None, 1));
    }

    #[test]
    fn only_a_plain_saved_password_can_be_filled() {
        let password = |text: &str| AuthCredential::Password(text.to_string().into());
        assert_eq!(fillable_password(&password("s3cret é")), Some("s3cret é"));
        for text in ["", "a\nb", "a\r", "\u{3}"] {
            assert_eq!(fillable_password(&password(text)), None, "{text:?}");
        }
        assert_eq!(fillable_password(&AuthCredential::Agent), None);
        let key = AuthCredential::PrivateKey {
            pem: String::new().into(),
            passphrase: Some("s3cret".to_string().into()),
            certificate: None,
        };
        assert_eq!(fillable_password(&key), None);
        assert_eq!(password_line("s3cret"), b"s3cret\r");
    }
}
