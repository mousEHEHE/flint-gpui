//! The grid screen: terminals of several sessions side by side, and typing into several of
//! them at once. A tile only points at a terminal, which stays in its session. While the grid
//! is on screen no session is, so each terminal is drawn once.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    actions, div, px, relative, AnyElement, AnyWindowHandle, App, Axis, Context, DragMoveEvent,
    Entity, EntityId, EventEmitter, FocusHandle, Focusable, MouseButton, SharedString,
    Subscription, WeakEntity, Window,
};
use gpui_component::{
    h_flex, tooltip::Tooltip, v_flex, Icon, IconName, Selectable as _, StyledExt as _,
    WindowExt as _,
};

use crate::i18n::tr;
use crate::theme;
use crate::trn;
use crate::ui::confirm_dialog;
use crate::ui::context_menu::{ContextMenuItem, PopoverMenu};
use crate::ui::controls::{self, TabStop as _};
use crate::ui::grid_layout::{Border, Direction, Rect, TileId};
use crate::ui::grid_tiles::Tiles;
use crate::ui::host_color;
use crate::ui::keymap;
use crate::ui::rems_from_px;
use crate::ui::server_session::ServerSession;
use crate::ui::shared_typing::{note, others, paste_question, Typed, TypingTile};
use crate::ui::terminal_palette::TerminalColors;
use crate::ui::terminal_tabs::SplitPanes;
use crate::ui::terminal_view::{TerminalEvent, TerminalView};

actions!(
    terminal_grid,
    [
        ToggleGrid,
        FocusTileLeft,
        FocusTileRight,
        FocusTileUp,
        FocusTileDown
    ]
);

pub(crate) const KEY_CONTEXT: &str = "TerminalGrid";

const HEAD_HEIGHT: f32 = 26.;
const BAR_HEIGHT: f32 = 40.;

pub(crate) enum GridEvent {
    /// Other tiles are on screen, another one has the keys, or terminals came or went.
    Changed,
    GoToSession(WeakEntity<ServerSession>, TileId),
    ReconnectRequested(WeakEntity<ServerSession>),
    CloseRequested,
}

/// A terminal of an open session.
struct OpenTerminal {
    id: TileId,
    session: Entity<ServerSession>,
    /// Its tab in the session.
    ix: usize,
    view: Entity<TerminalView>,
}

impl OpenTerminal {
    /// Keys still reach a program there.
    fn is_live(&self, cx: &App) -> bool {
        let view = self.view.read(cx);
        !view.has_exited && (view.is_local || self.session.read(cx).is_connected())
    }

    fn title(&self, cx: &App) -> String {
        self.session.read(cx).tab_label(self.ix, cx)
    }

    fn name_with_host(&self, cx: &App) -> String {
        let host = &self.session.read(cx).conn_info;
        format!("{} \u{b7} {}", host.display_name(), self.title(cx))
    }

    /// The session's own banner and prompts are out of sight here.
    fn trouble(&self, cx: &App) -> Option<&'static str> {
        let session = self.session.read(cx);
        let view = self.view.read(cx);
        if !view.is_local {
            if is_asking(session) {
                return Some(tr("Needs an answer"));
            }
            if session.reconnecting.is_some() {
                return Some(tr("Reconnecting\u{2026}"));
            }
            if session.disconnected.is_some() {
                return Some(tr("Disconnected"));
            }
        }
        view.has_exited.then_some(tr("Ended"))
    }
}

fn is_asking(session: &ServerSession) -> bool {
    session.host_key_prompt.is_some() || session.auth_prompt.is_some()
}

/// The session of the active tile shows that tile's terminal as its own active one, so that
/// snippets and commands go there. This is what it showed before.
struct Borrowed {
    session: WeakEntity<ServerSession>,
    terminal: Option<TileId>,
    split: Option<(TileId, TileId)>,
}

impl ServerSession {
    /// Bring the terminal of a tile to the front.
    pub(crate) fn show_tile(&mut self, tile: TileId, cx: &mut Context<Self>) {
        let ix = self
            .terminals
            .iter()
            .position(|terminal| terminal.read(cx).tile_id == tile);
        if let Some(ix) = ix {
            self.activate_terminal(ix, cx);
        }
    }
}

/// What the grid's owner has to know about.
#[derive(Clone, Default, PartialEq)]
struct Summary {
    active_session: Option<EntityId>,
    terminal_count: usize,
    shown: Vec<TileId>,
}

pub(crate) struct TerminalGrid {
    focus_handle: FocusHandle,
    window: AnyWindowHandle,
    /// In tab order. Weak: a session closes when its tab drops it.
    sessions: Vec<WeakEntity<ServerSession>>,
    _session_subscriptions: Vec<Subscription>,
    terminal_subscriptions: HashMap<EntityId, [Subscription; 2]>,
    tiles: Tiles,
    /// By host: the tiles of a session that is being connected again by hand. The new
    /// session's terminals take them in this order.
    reconnecting: HashMap<String, Vec<TileId>>,
    /// The terminals there were at the last look, to notice a new one.
    known: HashSet<TileId>,
    borrowed: Option<Borrowed>,
    is_shown: bool,
    /// The terminal the keys were last given to.
    focused_view: Option<EntityId>,
    is_focus_pending: bool,
    /// As last drawn in the bar.
    typing_note: Option<String>,
    is_add_menu_open: bool,
    /// See `Sidebar::menu_dismissed_at`.
    add_menu_dismissed_at: Option<Instant>,
    summary: Summary,
}

impl EventEmitter<GridEvent> for TerminalGrid {}

impl Focusable for TerminalGrid {
    /// The active tile's terminal, or the grid itself while that tile waits for one.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.active_terminal(cx) {
            Some(terminal) => terminal.view.focus_handle(cx),
            None => self.focus_handle.clone(),
        }
    }
}

impl TerminalGrid {
    pub(crate) fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            window: window.window_handle(),
            sessions: Vec::new(),
            _session_subscriptions: Vec::new(),
            terminal_subscriptions: HashMap::new(),
            tiles: Tiles::default(),
            reconnecting: HashMap::new(),
            known: HashSet::new(),
            borrowed: None,
            is_shown: false,
            focused_view: None,
            is_focus_pending: false,
            typing_note: None,
            is_add_menu_open: false,
            add_menu_dismissed_at: None,
            summary: Summary::default(),
        }
    }

    // What the owner calls.

    pub(crate) fn set_sessions(
        &mut self,
        sessions: &[Entity<ServerSession>],
        cx: &mut Context<Self>,
    ) {
        let sessions: Vec<_> = sessions.iter().map(Entity::downgrade).collect();
        if self.sessions == sessions {
            return;
        }
        self._session_subscriptions = sessions
            .iter()
            .filter_map(WeakEntity::upgrade)
            .map(|session| cx.observe(&session, |grid, _, cx| grid.sync(cx)))
            .collect();
        self.sessions = sessions;
        self.sync(cx);
    }

    pub(crate) fn terminal_count(&self) -> usize {
        self.summary.terminal_count
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub(crate) fn is_full(&self) -> bool {
        self.tiles.is_full()
    }

    /// Take over the terminals. `front` is the session that was on screen.
    pub(crate) fn show(&mut self, front: Option<&Entity<ServerSession>>, cx: &mut Context<Self>) {
        let front = front
            .and_then(|session| session.read(cx).active_terminal())
            .map(|terminal| terminal.read(cx).tile_id);
        let open: Vec<TileId> = self.open_terminals(cx).iter().map(|open| open.id).collect();
        self.tiles.open(&open, front);
        self.known = open.into_iter().collect();
        self.is_shown = !self.tiles.is_empty();
        self.focused_view = None;
        self.sync(cx);
    }

    /// Give the terminals back to their sessions.
    pub(crate) fn hide(&mut self, cx: &mut Context<Self>) {
        self.is_shown = false;
        self.is_add_menu_open = false;
        self.tiles.hide();
        self.give_back(cx);
        for open in self.open_terminals(cx) {
            open.view.update(cx, |view, cx| {
                view.is_in_grid = false;
                view.set_typing_shared(false, cx);
            });
        }
    }

    pub(crate) fn stop_typing(&mut self, cx: &mut Context<Self>) {
        if self.tiles.has_receivers() {
            self.tiles.stop_typing();
            self.sync(cx);
        }
    }

    pub(crate) fn active_session(&self, cx: &App) -> Option<Entity<ServerSession>> {
        self.session_of(self.tiles.active()?, cx)
    }

    pub(crate) fn close_active_tile(&mut self, cx: &mut Context<Self>) {
        if let Some(tile) = self.tiles.active() {
            self.close_tile(tile, cx);
        }
    }

    /// Keep the tiles of `session` for the one that is about to replace it.
    pub(crate) fn keep_for_reconnect(&mut self, session: &Entity<ServerSession>, cx: &App) {
        let session = session.read(cx);
        let own: Vec<TileId> = session
            .terminals
            .iter()
            .filter(|terminal| !terminal.read(cx).is_local)
            .map(|terminal| terminal.read(cx).tile_id)
            .collect();
        // One that never connected still holds the tiles of the session before it.
        if !own.is_empty() {
            self.reconnecting.insert(session.server_id.clone(), own);
        }
    }

    /// `session` is new and replaces one that had terminals.
    pub(crate) fn is_waiting_for(&self, session: &Entity<ServerSession>, cx: &App) -> bool {
        self.reconnecting.contains_key(&session.read(cx).server_id)
    }

    /// The host was closed, or its new session did not come.
    pub(crate) fn drop_reconnecting(&mut self, server_id: &str, cx: &mut Context<Self>) {
        if self.reconnecting.remove(server_id).is_some() {
            self.sync(cx);
        }
    }

    // Following the sessions.

    fn open_terminals(&self, cx: &App) -> Vec<OpenTerminal> {
        let mut open = Vec::new();
        for session in self.sessions.iter().filter_map(WeakEntity::upgrade) {
            for (ix, view) in session.read(cx).terminals.iter().enumerate() {
                open.push(OpenTerminal {
                    id: view.read(cx).tile_id,
                    session: session.clone(),
                    ix,
                    view: view.clone(),
                });
            }
        }
        open
    }

    fn active_terminal(&self, cx: &App) -> Option<OpenTerminal> {
        let active = self.tiles.active()?;
        self.open_terminals(cx)
            .into_iter()
            .find(|open| open.id == active)
    }

    /// Also for a tile that waits for its session to connect again.
    fn session_of(&self, tile: TileId, cx: &App) -> Option<Entity<ServerSession>> {
        let open = self.open_terminals(cx).into_iter().find(|t| t.id == tile);
        if let Some(open) = open {
            return Some(open.session);
        }
        let (server_id, _) = self
            .reconnecting
            .iter()
            .find(|(_, tiles)| tiles.contains(&tile))?;
        self.sessions
            .iter()
            .filter_map(WeakEntity::upgrade)
            .find(|session| session.read(cx).server_id == *server_id)
    }

    /// Bring the tiles in line with the terminals there are now.
    fn sync(&mut self, cx: &mut Context<Self>) {
        self.adopt_reconnected(cx);
        let open = self.open_terminals(cx);
        let kept: HashSet<TileId> = self.reconnecting.values().flatten().copied().collect();
        self.tiles
            .retain(|tile| kept.contains(&tile) || open.iter().any(|open| open.id == tile));
        self.watch_terminals(&open, cx);
        if self.is_shown {
            self.add_new_terminals(&open, cx);
            self.tiles.keep_receivers(|tile, view| {
                open.iter()
                    .any(|t| t.id == tile && t.view.entity_id() == view && t.is_live(cx))
            });
            self.borrow_active(&open, cx);
            self.show_and_hide(&open, cx);
            self.typing_note = self.current_note(cx);
        }
        // A terminal without a tile comes back from a reconnect without one.
        self.known = open.iter().map(|open| open.id).chain(kept).collect();

        let summary = Summary {
            active_session: self.active_session(cx).map(|session| session.entity_id()),
            terminal_count: open.len(),
            shown: self.shown_tiles(),
        };
        if self.summary != summary {
            self.summary = summary;
            cx.emit(GridEvent::Changed);
        }
        cx.notify();
    }

    fn shown_tiles(&self) -> Vec<TileId> {
        if !self.is_shown {
            return Vec::new();
        }
        self.tiles.shown().into_iter().map(|(id, _)| id).collect()
    }

    /// A session that was connected again by hand is a new one: its terminals take the places
    /// of the old ones.
    fn adopt_reconnected(&mut self, cx: &mut Context<Self>) {
        for session in self.sessions.iter().filter_map(WeakEntity::upgrade) {
            let session = session.read(cx);
            if session.terminals.is_empty() {
                continue;
            }
            let Some(tiles) = self.reconnecting.remove(&session.server_id) else {
                continue;
            };
            for (tile, terminal) in tiles.into_iter().zip(session.terminals.clone()) {
                terminal.update(cx, |view, _| view.tile_id = tile);
            }
        }
    }

    fn watch_terminals(&mut self, open: &[OpenTerminal], cx: &mut Context<Self>) {
        self.terminal_subscriptions
            .retain(|view, _| open.iter().any(|open| open.view.entity_id() == *view));
        for open in open {
            self.terminal_subscriptions
                .entry(open.view.entity_id())
                .or_insert_with(|| {
                    [
                        cx.subscribe(&open.view, |grid, view, event: &TerminalEvent, cx| {
                            if let TerminalEvent::Typed(typed) = event {
                                grid.pass_on(&view, typed, cx);
                            }
                        }),
                        // A password prompt came or went.
                        cx.observe(&open.view, |grid, _, cx| {
                            if !grid.tiles.has_receivers() {
                                return;
                            }
                            let note = grid.current_note(cx);
                            if grid.typing_note != note {
                                grid.typing_note = note;
                                cx.notify();
                            }
                        }),
                    ]
                });
        }
    }

    /// "New terminal" was pressed in the grid: the shell goes next to the others of its
    /// session. One of a session without a tile here stays out.
    fn add_new_terminals(&mut self, open: &[OpenTerminal], cx: &App) {
        let active_session = self.active_session(cx);
        for new in open.iter().filter(|open| !self.known.contains(&open.id)) {
            let tiles = self.tiles.all();
            if tiles.contains(&new.id) {
                continue;
            }
            let is_in_front = active_session.as_ref() == Some(&new.session);
            let beside = if is_in_front {
                self.tiles.active()
            } else {
                open.iter()
                    .find(|other| other.session == new.session && tiles.contains(&other.id))
                    .map(|other| other.id)
            };
            let Some(beside) = beside else { continue };
            if self.tiles.add(new.id, beside) && is_in_front {
                self.tiles.activate(new.id);
            }
        }
    }

    fn borrow_active(&mut self, open: &[OpenTerminal], cx: &mut Context<Self>) {
        let active = self.tiles.active();
        let active = open.iter().find(|open| Some(open.id) == active);
        let view = active.map(|active| active.view.entity_id());
        if self.focused_view != view {
            self.focused_view = view;
            self.is_focus_pending = true;
        }
        let session = active.map(|active| active.session.downgrade());
        if self.borrowed.as_ref().map(|b| &b.session) != session.as_ref() {
            self.give_back(cx);
        }
        let Some(active) = active else { return };
        if self.borrowed.is_none() {
            self.borrowed = Some(active.session.update(cx, |session, cx| {
                let id = |ix: usize| Some(session.terminals.get(ix)?.read(cx).tile_id);
                let split = session.split;
                Borrowed {
                    session: cx.weak_entity(),
                    terminal: id(session.active_terminal),
                    split: split.and_then(|(left, right)| Some((id(left)?, id(right)?))),
                }
            }));
        }
        active.session.update(cx, |session, _| {
            session.split = None;
            session.active_terminal = active.ix;
        });
    }

    fn give_back(&mut self, cx: &mut App) {
        let Some(borrowed) = self.borrowed.take() else {
            return;
        };
        let Some(session) = borrowed.session.upgrade() else {
            return;
        };
        session.update(cx, |session, cx| {
            let ids: Vec<TileId> = session
                .terminals
                .iter()
                .map(|terminal| terminal.read(cx).tile_id)
                .collect();
            (session.active_terminal, session.split) = panes_given_back(
                &ids,
                session.active_terminal,
                borrowed.terminal,
                borrowed.split,
            );
        });
    }

    /// Terminals on screen copy their screen, the others do not.
    fn show_and_hide(&self, open: &[OpenTerminal], cx: &mut Context<Self>) {
        let shown = self.shown_tiles();
        for open in open {
            let is_shown = shown.contains(&open.id);
            let is_receiver = self.tiles.is_receiver(open.id, open.view.entity_id());
            open.view.update(cx, |view, cx| {
                view.is_in_grid = true;
                view.set_visible(is_shown);
                view.set_typing_shared(is_receiver, cx);
            });
        }
        for session in self.sessions.iter().filter_map(WeakEntity::upgrade) {
            let is_shown = open
                .iter()
                .any(|open| open.session == session && shown.contains(&open.id));
            session.update(cx, |session, _| session.unseen.set_shown(is_shown));
        }
    }

    // Typing into several terminals.

    /// The tiles on screen as they are right now, not as last drawn.
    fn typing_tiles(&self, cx: &App) -> Vec<TypingTile> {
        let shown = self.shown_tiles();
        self.open_terminals(cx)
            .iter()
            .filter(|open| shown.contains(&open.id))
            .map(|open| TypingTile {
                id: open.id,
                is_receiver: self.tiles.is_receiver(open.id, open.view.entity_id())
                    && open.is_live(cx),
                is_asking_password: open.view.read(cx).shell.is_at_password_prompt(),
            })
            .collect()
    }

    fn current_note(&self, cx: &App) -> Option<String> {
        note(self.tiles.active()?, &self.typing_tiles(cx))
    }

    fn pass_on(&mut self, from: &Entity<TerminalView>, typed: &Typed, cx: &mut Context<Self>) {
        let receivers = others(from.read(cx).tile_id, &self.typing_tiles(cx));
        match typed {
            Typed::Key(_) | Typed::Text(_) => self.deliver(&receivers, typed, cx),
            Typed::Paste(text) => self.paste(from, receivers, text, cx),
        }
    }

    fn deliver(&self, receivers: &[TileId], typed: &Typed, cx: &mut Context<Self>) {
        for open in self.open_terminals(cx) {
            if receivers.contains(&open.id) {
                open.view
                    .update(cx, |view, cx| view.receive_typed(typed, cx));
            }
        }
    }

    /// Asks once for all of them when the paste would run commands in any.
    fn paste(
        &mut self,
        from: &Entity<TerminalView>,
        receivers: Vec<TileId>,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let running = self
            .open_terminals(cx)
            .iter()
            .filter(|open| open.view == *from || receivers.contains(&open.id))
            .filter(|open| open.view.read(cx).runs_pasted_lines(text))
            .count();
        if running == 0 {
            self.paste_now(from, &receivers, text, cx);
            return;
        }
        let question = paste_question(text, receivers.len() + 1, running);
        let (grid, from) = (cx.weak_entity(), from.downgrade());
        let text = text.to_string();
        let asked = self.window.update(cx, |_, window, cx| {
            confirm_dialog::ask(question, window, cx, move |_, cx| {
                grid.update(cx, |grid, cx| {
                    if let Some(from) = from.upgrade() {
                        grid.paste_now(&from, &receivers, &text, cx);
                    }
                })
                .ok();
            });
        });
        if let Err(e) = asked {
            tracing::warn!(%e, "could not ask about the paste, nothing pasted");
        }
    }

    /// Into the terminal it was made in, and those of `asked` that still take part.
    fn paste_now(
        &mut self,
        from: &Entity<TerminalView>,
        asked: &[TileId],
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let mut receivers = others(from.read(cx).tile_id, &self.typing_tiles(cx));
        receivers.retain(|tile| asked.contains(tile));
        let paste = Typed::Paste(text.to_string());
        from.update(cx, |view, cx| view.receive_typed(&paste, cx));
        self.deliver(&receivers, &paste, cx);
    }

    fn type_into_all(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown_tiles();
        for open in self.open_terminals(cx) {
            if shown.contains(&open.id) && open.is_live(cx) {
                self.tiles
                    .set_receiver(open.id, open.view.entity_id(), true);
            }
        }
        self.changed_by_user(cx);
    }

    // What the user does in the grid.

    fn changed_by_user(&mut self, cx: &mut Context<Self>) {
        // A button may have taken the keys.
        self.is_focus_pending = true;
        self.sync(cx);
    }

    fn activate(&mut self, tile: TileId, cx: &mut Context<Self>) {
        if self.tiles.active() != Some(tile) {
            self.tiles.activate(tile);
            self.sync(cx);
        }
    }

    fn move_keys(&mut self, direction: Direction, cx: &mut Context<Self>) {
        self.tiles.activate_neighbour(direction);
        self.changed_by_user(cx);
    }

    fn close_tile(&mut self, tile: TileId, cx: &mut Context<Self>) {
        self.tiles.close(tile);
        self.changed_by_user(cx);
    }

    fn add_tile(&mut self, tile: TileId, cx: &mut Context<Self>) {
        self.is_add_menu_open = false;
        self.show_tile(tile, cx);
    }

    /// Bring a terminal on screen with the keys. `false` when the grid has no room for it.
    pub(crate) fn show_tile(&mut self, tile: TileId, cx: &mut Context<Self>) -> bool {
        let is_shown = self.tiles.show(tile);
        self.changed_by_user(cx);
        is_shown
    }

    /// The name of a terminal while typing goes to several, to say which one got a snippet.
    pub(crate) fn name_while_typing(&self, tile: TileId, cx: &App) -> Option<String> {
        let mut open = self.open_terminals(cx).into_iter();
        let open = open.find(|open| self.tiles.has_receivers() && open.id == tile)?;
        Some(open.name_with_host(cx))
    }

    fn take_focus_if_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.focus_handle(cx);
        // A click beside the terminals, on a border or the bar, leaves the keys on the grid itself.
        let is_adrift = self.focus_handle.is_focused(window);
        // A dialog on top keeps the keyboard until it closes.
        if window.has_active_dialog(cx) {
            return;
        }
        // The tile's own search field keeps it too.
        if (std::mem::take(&mut self.is_focus_pending) || is_adrift)
            && !target.contains_focused(window, cx)
        {
            target.focus(window, cx);
        }
    }

    // Drawing.

    fn render_bar(&self, open: &[OpenTerminal], cx: &mut Context<Self>) -> AnyElement {
        let shown_count = self.shown_tiles().len();
        let is_typing = self.typing_note.is_some();
        let ground = match is_typing {
            true => theme::warning().opacity(0.18),
            false => gpui::transparent_black(),
        };
        let label = match &self.typing_note {
            Some(note) => div().text_color(theme::text()).child(note.clone()),
            None => div().text_color(theme::text_dim()).child(trn!(
                shown_count,
                "{count} terminal",
                "{count} terminals"
            )),
        };
        let typing_button = if is_typing {
            Some(
                controls::primary_button("grid-stop", tr("Stop")).on_click(cx.listener(
                    |grid, _, _, cx| {
                        grid.tiles.stop_typing();
                        grid.changed_by_user(cx);
                    },
                )),
            )
        } else {
            (shown_count > 1).then(|| {
                controls::quiet_button("grid-type-all", tr("Type into all"))
                    .on_click(cx.listener(|grid, _, _, cx| grid.type_into_all(cx)))
            })
        };
        let is_maximized = self.tiles.maximized().is_some();
        let even_button = (!is_maximized && shown_count > 1).then(|| {
            controls::quiet_button("grid-even", tr("Tile evenly")).on_click(cx.listener(
                |grid, _, _, cx| {
                    grid.tiles.tile_evenly();
                    grid.changed_by_user(cx);
                },
            ))
        });
        let all_button = self.tiles.maximized().map(|tile| {
            controls::quiet_button("grid-show-all", tr("Show all tiles"))
                .on_click(cx.listener(move |grid, _, _, cx| grid.toggle_maximized(tile, cx)))
        });
        let leave = controls::icon_button("grid-leave", Icon::new(IconName::Close), false, cx)
            .tooltip(|window, cx| {
                Tooltip::new(keymap::with_label(tr("Leave grid"), "tabs.grid", cx))
                    .build(window, cx)
            })
            .on_click(cx.listener(|_, _, _, cx| cx.emit(GridEvent::CloseRequested)));
        h_flex()
            .flex_none()
            .h(rems_from_px(BAR_HEIGHT))
            .px(rems_from_px(12.))
            .gap(rems_from_px(8.))
            .items_center()
            .bg(ground)
            .border_b_1()
            .border_color(theme::seam())
            .text_size(rems_from_px(13.))
            .child(label.flex_1().min_w_0().truncate())
            .children(self.render_add_menu(open, cx))
            .children(even_button)
            .children(all_button)
            .children(typing_button)
            .child(leave)
            .into_any_element()
    }

    fn render_add_menu(
        &self,
        open: &[OpenTerminal],
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.tiles.is_full() || self.tiles.maximized().is_some() {
            return None;
        }
        let tiles = self.tiles.all();
        let items: Vec<ContextMenuItem> = open
            .iter()
            .filter(|open| !tiles.contains(&open.id))
            .enumerate()
            .map(|(row, open)| {
                let id = open.id;
                ContextMenuItem::new(
                    ("grid-add", row),
                    open.name_with_host(cx),
                    cx.listener(move |grid, _, _, cx| grid.add_tile(id, cx)),
                )
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        let trigger = controls::quiet_button("grid-add-button", tr("Add terminal"))
            .selected(self.is_add_menu_open)
            .on_click(cx.listener(|grid, _, _, cx| {
                // The outside-click dismiss ran first.
                let was_dismissed = grid
                    .add_menu_dismissed_at
                    .take()
                    .is_some_and(|at| at.elapsed() < Duration::from_millis(200));
                grid.is_add_menu_open = !was_dismissed && !grid.is_add_menu_open;
                cx.notify();
            }));
        Some(
            PopoverMenu::new("grid-add-menu", self.is_add_menu_open, trigger)
                .items(items)
                .on_dismiss(cx.listener(|grid, _, _, cx| {
                    grid.add_menu_dismissed_at = Some(Instant::now());
                    grid.is_add_menu_open = false;
                    cx.notify();
                })),
        )
    }

    fn toggle_maximized(&mut self, tile: TileId, cx: &mut Context<Self>) {
        self.tiles.toggle_maximized(tile);
        self.changed_by_user(cx);
    }

    fn render_tile(
        &self,
        tile: TileId,
        area: Rect,
        open: Option<&OpenTerminal>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_active = self.tiles.active() == Some(tile);
        let is_receiver = open.is_some_and(|open| {
            self.tiles.is_receiver(tile, open.view.entity_id()) && open.is_live(cx)
        });
        let border = match (is_receiver, is_active) {
            (true, _) => theme::warning(),
            (false, true) => theme::accent(),
            (false, false) => theme::seam(),
        };
        let body = match open {
            Some(open) => open.view.clone().into_any_element(),
            None => self.render_waiting(tile, cx),
        };
        v_flex()
            .absolute()
            .left(relative(area.x))
            .top(relative(area.y))
            .w(relative(area.width))
            .h(relative(area.height))
            .overflow_hidden()
            .border_2()
            .border_color(border)
            .child(self.render_head(tile, is_active, is_receiver, open, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .capture_any_mouse_down(
                        cx.listener(move |grid, _, _, cx| grid.activate(tile, cx)),
                    )
                    .child(body),
            )
            .into_any_element()
    }

    fn render_head(
        &self,
        tile: TileId,
        is_active: bool,
        is_receiver: bool,
        open: Option<&OpenTerminal>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let session = self.session_of(tile, cx);
        let host = session.as_ref().map(|session| {
            let session = session.read(cx);
            session.conn_info.display_name().to_string()
        });
        let is_on_host = open.is_none_or(|open| !open.view.read(cx).is_local);
        let color = session
            .as_ref()
            .and_then(|session| session.read(cx).color)
            .filter(|_| is_on_host)
            .and_then(theme::host_color);
        let title = open.map(|open| open.title(cx));
        let trouble = open.and_then(|open| open.trouble(cx));
        let can_reconnect = open.is_some_and(|open| {
            !open.view.read(cx).is_local && open.session.read(cx).disconnected.is_some()
        });
        let group = SharedString::from(format!("grid-head-{tile:?}"));
        let button = |action: &'static str, icon: Icon, tip: &'static str| {
            div()
                .id(SharedString::from(format!("grid-{action}-{tile:?}")))
                .tab_button()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(rems_from_px(20.))
                .rounded(rems_from_px(theme::row_radius()))
                .cursor_pointer()
                .text_color(theme::muted_gray())
                .hover(|s| s.bg(theme::element_hover()).text_color(theme::text()))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(icon.size(rems_from_px(13.)))
        };
        let is_maximized = self.tiles.maximized().is_some();
        let go_to = session.as_ref().map(|session| {
            let session = session.downgrade();
            let icon = Icon::empty().path("icons/arrow-right.svg");
            button("go", icon, tr("Go to session")).on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(GridEvent::GoToSession(session.clone(), tile))
            }))
        });
        let (size_icon, size_tip) = match is_maximized {
            true => ("icons/minimize-2.svg", tr("Show all tiles")),
            false => ("icons/maximize-2.svg", tr("Maximize")),
        };
        let maximize = button("maximize", Icon::empty().path(size_icon), size_tip)
            .on_click(cx.listener(move |grid, _, _, cx| grid.toggle_maximized(tile, cx)));
        let close = button("close", Icon::new(IconName::Close), tr("Remove from grid"))
            .on_click(cx.listener(move |grid, _, _, cx| grid.close_tile(tile, cx)));
        let reconnect = session.filter(|_| can_reconnect).map(|session| {
            let session = session.downgrade();
            button(
                "reconnect",
                Icon::empty().path("icons/rotate-cw.svg"),
                tr("Reconnect"),
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(GridEvent::ReconnectRequested(session.clone()))
            }))
        });
        let switch = open
            .filter(|open| !is_maximized && open.is_live(cx))
            .map(|open| {
                let (view, grid) = (open.view.entity_id(), cx.weak_entity());
                controls::switch(
                    SharedString::from(format!("grid-type-{tile:?}")),
                    is_receiver,
                    move |is_on, _, cx| {
                        grid.update(cx, |grid, cx| {
                            grid.tiles.set_receiver(tile, view, is_on);
                            grid.changed_by_user(cx);
                        })
                        .ok();
                    },
                )
                .tab_stop(false)
                .accessibility_label(tr("Type here too"))
                .tooltip(tr("Type here too"))
            });
        h_flex()
            .group(group.clone())
            .flex_none()
            .h(rems_from_px(HEAD_HEIGHT))
            .px(rems_from_px(8.))
            .gap(rems_from_px(6.))
            .items_center()
            .text_size(rems_from_px(12.))
            .bg(match is_active {
                true => theme::accent_soft(),
                false => theme::tabbar_background(),
            })
            .child(
                h_flex()
                    .id(SharedString::from(format!("grid-name-{tile:?}")))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(rems_from_px(6.))
                    .items_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |grid, _, window, cx| {
                            window.prevent_default();
                            grid.tiles.activate(tile);
                            grid.changed_by_user(cx);
                        }),
                    )
                    .on_click(cx.listener(move |grid, event: &gpui::ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            grid.toggle_maximized(tile, cx);
                        }
                    }))
                    .children(color.map(host_color::mark))
                    .children(host.map(|host| {
                        div()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .text_color(match is_active {
                                true => theme::text(),
                                false => theme::muted_gray(),
                            })
                            .child(host)
                    }))
                    .children(title.map(|title| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text_dim())
                            .child(title)
                    }))
                    .children(trouble.map(|trouble| {
                        div()
                            .flex_none()
                            .text_color(theme::warning())
                            .child(trouble)
                    })),
            )
            .children(reconnect)
            .child(
                h_flex()
                    .flex_none()
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .children(go_to)
                    .child(maximize)
                    .child(close),
            )
            .children(switch)
            .into_any_element()
    }

    /// In place of a terminal that is not back yet.
    fn render_waiting(&self, tile: TileId, cx: &App) -> AnyElement {
        let session = self.session_of(tile, cx);
        let text = match session.as_ref().map(|session| session.read(cx)) {
            None => tr("Not connected"),
            Some(session) if is_asking(session) => {
                tr("The host needs an answer. Go to its session.")
            }
            Some(session) if session.has_connect_failure() => tr("Could not connect"),
            Some(_) => tr("Connecting\u{2026}"),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(rems_from_px(13.))
            .text_color(theme::text_dim())
            .child(text)
            .into_any_element()
    }

    fn on_border_drag(&mut self, event: &DragMoveEvent<DraggedBorder>, cx: &mut Context<Self>) {
        let DraggedBorder(border) = *event.drag(cx);
        let (area, pointer) = (event.bounds, event.event.position);
        if area.size.width <= px(0.) || area.size.height <= px(0.) {
            return;
        }
        self.tiles.move_border(
            border,
            (pointer.x - area.left()) / area.size.width,
            (pointer.y - area.top()) / area.size.height,
        );
        cx.notify();
    }
}

/// The position of a dragged border in `Tiles::borders`. Also the (empty) drag preview.
#[derive(Clone, Copy)]
struct DraggedBorder(usize);

impl Render for DraggedBorder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

fn render_border(ix: usize, border: Border) -> impl IntoElement {
    let area = border.area;
    let group = SharedString::from(format!("grid-border-{ix}"));
    let line = div()
        .absolute()
        .group_hover(group.clone(), |s| s.bg(theme::accent()));
    let strip = div().id(group.clone()).group(group).absolute();
    let strip = match border.axis {
        Axis::Horizontal => strip
            .left(relative(area.x + area.width * border.ratio))
            .top(relative(area.y))
            .h(relative(area.height))
            .w(px(6.))
            .ml(px(-3.))
            .cursor_col_resize()
            .child(line.left(px(2.)).w(px(2.)).h_full()),
        Axis::Vertical => strip
            .left(relative(area.x))
            .top(relative(area.y + area.height * border.ratio))
            .w(relative(area.width))
            .h(px(6.))
            .mt(px(-3.))
            .cursor_row_resize()
            .child(line.top(px(2.)).h(px(2.)).w_full()),
    };
    strip.on_drag(DraggedBorder(ix), |border, _, _, cx| cx.new(|_| *border))
}

impl Render for TerminalGrid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.take_focus_if_pending(window, cx);
        let open = self.open_terminals(cx);
        let tiles: Vec<AnyElement> = self
            .tiles
            .shown()
            .into_iter()
            .map(|(tile, area)| {
                let open = open.iter().find(|open| open.id == tile);
                self.render_tile(tile, area, open, cx)
            })
            .collect();
        let borders = self.tiles.borders().into_iter().enumerate();
        v_flex()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(
                cx.listener(|grid, _: &FocusTileLeft, _, cx| grid.move_keys(Direction::Left, cx)),
            )
            .on_action(
                cx.listener(|grid, _: &FocusTileRight, _, cx| grid.move_keys(Direction::Right, cx)),
            )
            .on_action(
                cx.listener(|grid, _: &FocusTileUp, _, cx| grid.move_keys(Direction::Up, cx)),
            )
            .on_action(
                cx.listener(|grid, _: &FocusTileDown, _, cx| grid.move_keys(Direction::Down, cx)),
            )
            .bg(TerminalColors::current(cx).pane)
            .child(self.render_bar(&open, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_drag_move(cx.listener(|grid, event, _, cx| grid.on_border_drag(event, cx)))
                    .children(tiles)
                    .children(borders.map(|(ix, border)| render_border(ix, border))),
            )
    }
}

/// The active tab and the panes a session gets back when its terminals are `ids` now.
/// `current` is the active tab until then.
fn panes_given_back(
    ids: &[TileId],
    current: usize,
    terminal: Option<TileId>,
    split: Option<(TileId, TileId)>,
) -> (usize, SplitPanes) {
    let position = |tile: TileId| ids.iter().position(|id| *id == tile);
    let (left, right) = match split {
        Some((left, right)) => (position(left), position(right)),
        None => (None, None),
    };
    // A split pane that closed leaves the keys to the other one.
    let active = terminal
        .and_then(position)
        .or(left)
        .or(right)
        .unwrap_or(current.min(ids.len().saturating_sub(1)));
    (active, left.zip(right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_gets_its_panes_back() {
        let ids: Vec<TileId> = (0..4).map(|_| TileId::next()).collect();
        let [a, b, c, _] = ids[..] else { panic!() };
        // The grid had the keys in the last tab.
        let split = Some((a, c));
        assert_eq!(panes_given_back(&ids, 3, Some(c), split), (2, Some((0, 2))));
        assert_eq!(panes_given_back(&ids, 3, Some(b), None), (1, None));
        // The tab before them closed meanwhile.
        assert_eq!(
            panes_given_back(&[b, c, a], 0, Some(c), split),
            (1, Some((2, 1)))
        );
        // One pane closed: the split ends and the other one has the keys.
        assert_eq!(panes_given_back(&[b, a], 0, Some(c), split), (1, None));
        // Everything it showed is gone.
        assert_eq!(panes_given_back(&[b], 5, Some(c), None), (0, None));
        assert_eq!(panes_given_back(&[], 0, Some(c), split), (0, None));
    }
}
