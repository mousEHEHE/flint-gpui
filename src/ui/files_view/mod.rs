//! The SFTP tab: any number of file panes side by side, each with this
//! computer or a server. A server pane has a connection of its own, for the
//! reason given in `peer_link`.

mod transfers;

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::prelude::*;
use gpui::{
    div, AnyElement, App, AsyncApp, Context, Entity, EventEmitter, FocusHandle, Focusable,
    ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window,
};
use gpui_component::{
    h_flex,
    input::{InputEvent, InputState},
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, IconName, WindowExt as _,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::connection::Connection;
use crate::core_errors::tr_error;
use crate::i18n::{tr, tr_in};
use crate::preferences::{FolderOwner, Preferences};
use crate::ssh::{AuthError, SftpEvent, SftpHandle, SshConnection, SshConnectionEvent, SshRoute};
use crate::theme;
use crate::trf;
use crate::ui::controls;
use crate::ui::file_pane::{
    source_icon, source_pill, EntryRef, FilePane, FilePaneEvent, PaneKind, SourcePillClick,
};
use crate::ui::file_pane_keys::{SwitchPane, KEY_CONTEXT};
use crate::ui::host_icon::{host_glyph, sidebar_glyph_color};
use crate::ui::server_session::{
    auth_prompt_card, capitalize_first, failure_message, hop_identity, host_key_card,
    is_alive_after_wake, modal_overlay, set_hop_password, trust_host_key, AnswerHandler,
    AuthPromptState, ConnectFailure, HostKeyPromptState, CONNECTION_CLOSED,
};
use crate::ui::sftp_browser::{
    copy_local_items, copy_remote_items, create_remote_file, delete_local_items,
    delete_remote_items, list_failure_report, load_local_entries, load_preview, move_local_items,
    move_remote_items, move_to_trash, peer_failure_title, read_local_head, set_remote_mode,
    ListFailureReport, MOVED_TO_TRASH,
};
use crate::ui::transfer_conflict::TransferConflict;
use crate::ui::{hidden_hosts, rems_from_px, VaultState};
use crate::vault::ServerEntrySummary;
use transfers::Transfer;

/// Narrower than this a pane has no room for names, so the row scrolls.
const MIN_PANE_WIDTH: f32 = 300.;
/// How many hosts an empty pane offers right away.
const OFFERED_HOSTS: usize = 6;

pub type PaneId = u64;

pub enum FilesViewEvent {
    /// The user wants to choose what the pane shows.
    SourcePickerRequested(PaneId),
    ConnectRequested {
        pane: PaneId,
        host: Uuid,
    },
    HostKeyAccepted {
        entry_id: String,
        fingerprint: String,
    },
    Status(String),
    Failed(String),
    TransferConflict,
}

/// Where files are: this computer or a server, by its vault id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Local,
    Server(String),
}

struct Pane {
    id: PaneId,
    source: Source,
    /// Has the keys while there is no file list to take them.
    focus: FocusHandle,
}

enum Source {
    Empty,
    Local(Files),
    Server(Box<Server>),
}

struct Files {
    pane: Entity<FilePane>,
    /// The folder the user waits for. A listing of another one never moves the pane.
    pending: Option<String>,
    _subscription: Subscription,
}

struct Server {
    info: Connection,
    /// Kept for a retry with another password and for a host key just accepted.
    route: Arc<Mutex<SshRoute>>,
    connection: Option<SshConnection>,
    sftp: Option<SftpHandle>,
    files: Option<Files>,
    failure: Option<ConnectFailure>,
    was_connected: bool,
    /// The folder shown before the connection was lost.
    last_dir: Option<String>,
    host_key_prompt: Option<HostKeyPromptState>,
    auth_prompt: Option<AuthPromptState>,
    password_input: Option<Entity<InputState>>,
    /// Follows the connection. Dropping it closes the connection.
    _task: Task<()>,
    _events: Option<Task<()>>,
}

impl Pane {
    fn files(&self) -> Option<&Files> {
        match &self.source {
            Source::Empty => None,
            Source::Local(files) => Some(files),
            Source::Server(server) => server.files.as_ref(),
        }
    }

    fn files_mut(&mut self) -> Option<&mut Files> {
        match &mut self.source {
            Source::Empty => None,
            Source::Local(files) => Some(files),
            Source::Server(server) => server.files.as_mut(),
        }
    }

    fn server_mut(&mut self) -> Option<&mut Server> {
        match &mut self.source {
            Source::Server(server) => Some(server),
            _ => None,
        }
    }

    fn sftp(&self) -> Option<SftpHandle> {
        match &self.source {
            Source::Server(server) if server.failure.is_none() => server.sftp.clone(),
            _ => None,
        }
    }

    fn place(&self) -> Option<Place> {
        match &self.source {
            Source::Empty => None,
            Source::Local(_) => Some(Place::Local),
            Source::Server(server) => Some(Place::Server(server.info.id.clone())),
        }
    }

    fn label(&self) -> SharedString {
        match &self.source {
            Source::Empty => tr("Choose a source").into(),
            Source::Local(_) => tr_in("files", "Local").into(),
            Source::Server(server) => server.info.display_name().to_string().into(),
        }
    }

    fn focus_target(&self, cx: &App) -> FocusHandle {
        match self.files() {
            Some(files) => files.pane.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

pub struct FilesView {
    vault_state: Entity<VaultState>,
    panes: Vec<Pane>,
    next_pane_id: PaneId,
    /// The panes in the order the keys were in them, the newest last. A copy
    /// goes to the newest one that is not its source.
    recent: Vec<PaneId>,
    /// This pane takes the keys on the next draw.
    focus_pending: Option<PaneId>,
    scroll: ScrollHandle,
    /// Cmd+C in the pane, for a paste in any pane.
    copied: Option<(Place, Vec<EntryRef>)>,
    transfers: Vec<Transfer>,
    conflicts: VecDeque<TransferConflict<Place>>,
    next_conflict_id: u64,
    is_conflict_choice_for_all: bool,
}

impl EventEmitter<FilesViewEvent> for FilesView {}

impl Focusable for FilesView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let active = self.active().and_then(|id| self.pane(id));
        match active.or(self.panes.first()) {
            Some(pane) => pane.focus_target(cx),
            None => cx.focus_handle(),
        }
    }
}

fn home_dir() -> String {
    dirs::home_dir().map_or("/".into(), |home| home.to_string_lossy().into_owned())
}

/// The pane a copy from `from` goes to: the one used last, else its neighbour.
fn copy_target(order: &[PaneId], recent: &[PaneId], from: PaneId) -> Option<PaneId> {
    let used = recent
        .iter()
        .rev()
        .find(|id| **id != from && order.contains(id));
    used.copied().or_else(|| {
        let at = order.iter().position(|id| *id == from)?;
        let after = order.get(at + 1);
        after
            .or(at.checked_sub(1).and_then(|before| order.get(before)))
            .copied()
    })
}

impl FilesView {
    pub fn new(vault_state: Entity<VaultState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            vault_state,
            panes: Vec::new(),
            next_pane_id: 0,
            recent: Vec::new(),
            focus_pending: None,
            scroll: ScrollHandle::new(),
            copied: None,
            transfers: Vec::new(),
            conflicts: VecDeque::new(),
            next_conflict_id: 0,
            is_conflict_choice_for_all: false,
        };
        this.reset(cx);
        this
    }

    /// This computer beside an empty pane, as when the tab is opened first.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        for transfer in &self.transfers {
            transfer.stop();
        }
        self.transfers.clear();
        self.conflicts.clear();
        self.copied = None;
        self.panes.clear();
        self.recent.clear();
        self.push_pane(cx);
        self.push_pane(cx);
        let first = self.panes[0].id;
        self.show_local(first, cx);
        self.focus_pending = None;
    }

    fn push_pane(&mut self, cx: &mut Context<Self>) -> PaneId {
        self.next_pane_id += 1;
        self.panes.push(Pane {
            id: self.next_pane_id,
            source: Source::Empty,
            focus: cx.focus_handle(),
        });
        self.next_pane_id
    }

    fn add_pane(&mut self, cx: &mut Context<Self>) {
        let id = self.push_pane(cx);
        self.focus_pending = Some(id);
        self.scroll.scroll_to_item(self.panes.len() - 1);
        self.sources_changed(cx);
    }

    fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.panes.iter().find(|pane| pane.id == id)
    }

    fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|pane| pane.id == id)
    }

    fn active(&self) -> Option<PaneId> {
        self.recent.last().copied()
    }

    fn target_of(&self, from: PaneId) -> Option<PaneId> {
        let order: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|pane| pane.files().is_some())
            .map(|pane| pane.id)
            .collect();
        copy_target(&order, &self.recent, from)
    }

    fn sftp_of(&self, place: &Place) -> Option<SftpHandle> {
        let Place::Server(_) = place else { return None };
        self.panes
            .iter()
            .filter(|pane| pane.place().as_ref() == Some(place))
            .find_map(Pane::sftp)
    }

    fn label_of(&self, place: &Place) -> String {
        match place {
            Place::Local => tr("this computer").to_string(),
            Place::Server(_) => self
                .panes
                .iter()
                .find(|pane| pane.place().as_ref() == Some(place))
                .map(|pane| pane.label().to_string())
                .unwrap_or_default(),
        }
    }

    /// Each pane's menu names the pane its files would go to.
    fn sources_changed(&mut self, cx: &mut Context<Self>) {
        let is_closable = self.panes.len() > 1;
        for pane in &self.panes {
            let Some(files) = pane.files() else { continue };
            let target = self.target_of(pane.id).and_then(|id| self.pane(id));
            let target = target.map(Pane::label);
            files.pane.update(cx, |files, cx| {
                files.is_closable = is_closable;
                files.set_transfer_label("Copy".into(), target, cx);
            });
        }
        cx.notify();
    }

    fn follow_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.has_active_dialog(cx) {
            let pending = self.focus_pending.take();
            if let Some(pane) = pending.and_then(|id| self.pane(id)) {
                pane.focus_target(cx).focus(window, cx);
            }
            // Its files came while the pane waited for them.
            let waiting = self
                .panes
                .iter()
                .find(|pane| pane.files().is_some() && pane.focus.is_focused(window));
            if let Some(pane) = waiting {
                pane.focus_target(cx).focus(window, cx);
            }
        }
        let focused = self.panes.iter().find(|pane| {
            pane.focus.contains_focused(window, cx)
                || pane.focus_target(cx).contains_focused(window, cx)
        });
        let Some(id) = focused.map(|pane| pane.id) else {
            return;
        };
        if self.active() != Some(id) {
            self.recent.retain(|other| *other != id);
            self.recent.push(id);
            self.sources_changed(cx);
        }
    }

    fn on_switch_pane(&mut self, _: &SwitchPane, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.active().and_then(|id| {
            let position = self.panes.iter().position(|pane| pane.id == id)?;
            Some((position + 1) % self.panes.len())
        });
        let Some(pane) = self.panes.get(at.unwrap_or(0)) else {
            return;
        };
        pane.focus_target(cx).focus(window, cx);
        self.scroll.scroll_to_item(at.unwrap_or(0));
    }

    fn follow_pane(
        &self,
        id: PaneId,
        kind: PaneKind,
        path: String,
        cx: &mut Context<Self>,
    ) -> Files {
        let pane = cx.new(|cx| FilePane::new(kind, path, cx));
        let subscription = cx.subscribe(&pane, move |this, _, event, cx| {
            this.on_pane_event(id, event, cx)
        });
        Files {
            pane,
            pending: None,
            _subscription: subscription,
        }
    }

    pub fn show_local(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let home = home_dir();
        let files = self.follow_pane(id, PaneKind::Local, home.clone(), cx);
        self.set_source(id, Source::Local(files), cx);
        self.navigate(id, home, cx);
    }

    fn set_source(&mut self, id: PaneId, source: Source, cx: &mut Context<Self>) {
        self.fail_transfers_of(id, cx);
        let Some(pane) = self.pane_mut(id) else {
            return;
        };
        pane.source = source;
        self.focus_pending = Some(id);
        self.sources_changed(cx);
    }

    /// Why the pane cannot show something else now, if it cannot.
    pub fn switch_refusal(&self, id: PaneId) -> Option<String> {
        let is_busy = self.transfers.iter().any(|t| t.is_running_on(id));
        is_busy.then(|| tr("Wait for the transfers of this pane, or cancel them.").to_string())
    }

    fn close_pane(&mut self, id: PaneId, cx: &mut Context<Self>) {
        if self.panes.len() < 2 {
            return;
        }
        if let Some(refusal) = self.switch_refusal(id) {
            cx.emit(FilesViewEvent::Failed(refusal));
            return;
        }
        self.panes.retain(|pane| pane.id != id);
        self.recent.retain(|other| *other != id);
        self.focus_pending = self.active().or(self.panes.first().map(|pane| pane.id));
        self.sources_changed(cx);
    }

    pub fn close_active_pane(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active() {
            self.close_pane(id, cx);
        }
    }

    /// The host was removed from the vault.
    pub fn drop_host(&mut self, entry_id: &str, cx: &mut Context<Self>) {
        let place = Place::Server(entry_id.to_string());
        let shown: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|pane| pane.place().as_ref() == Some(&place))
            .map(|pane| pane.id)
            .collect();
        for id in shown {
            self.set_source(id, Source::Empty, cx);
        }
    }

    pub fn connect(
        &mut self,
        id: PaneId,
        info: Connection,
        route: SshRoute,
        cx: &mut Context<Self>,
    ) {
        self.start_server(id, info, Arc::new(Mutex::new(route)), cx);
    }

    fn start_server(
        &mut self,
        id: PaneId,
        info: Connection,
        route: Arc<Mutex<SshRoute>>,
        cx: &mut Context<Self>,
    ) {
        tracing::info!(target: "flint::ssh", host = %info.display_name(), "connecting a pane of the SFTP tab");
        let conn = SshConnection::spawn(route.lock().expect("route mutex").clone());
        let task = cx.spawn(async move |this, cx| drive(conn, id, &this, cx).await);
        let last_dir = self
            .pane(id)
            .filter(|pane| pane.place() == Some(Place::Server(info.id.clone())))
            .and_then(|pane| match &pane.source {
                Source::Server(server) => server.last_dir.clone(),
                _ => None,
            });
        let server = Server {
            info,
            last_dir,
            route,
            connection: None,
            sftp: None,
            files: None,
            failure: None,
            was_connected: false,
            host_key_prompt: None,
            auth_prompt: None,
            password_input: None,
            _task: task,
            _events: None,
        };
        self.set_source(id, Source::Server(Box::new(server)), cx);
    }

    /// With a password typed after a rejected one the same route is used
    /// again. Without, the host is read from the vault: it may have been edited.
    fn retry(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(server) = self.pane_mut(id).and_then(Pane::server_mut) else {
            return;
        };
        let password = server
            .password_input
            .as_ref()
            .map(|input| Zeroizing::new(input.read(cx).value().to_string()))
            .filter(|password| !password.is_empty());
        let (info, route) = (server.info.clone(), server.route.clone());
        if let (Some(password), Some(failure)) = (password, &server.failure) {
            let is_set = set_hop_password(
                &mut route.lock().expect("route mutex"),
                &failure.entry_id,
                &password,
            );
            if is_set {
                self.start_server(id, info, route, cx);
                return;
            }
        }
        if let Ok(host) = Uuid::parse_str(&info.id) {
            cx.emit(FilesViewEvent::ConnectRequested { pane: id, host });
        }
    }

    fn connected(
        &mut self,
        id: PaneId,
        conn: SshConnection,
        sftp: SftpHandle,
        home: String,
        cx: &mut Context<Self>,
    ) {
        let files = self.follow_pane(id, PaneKind::Peer, "/".into(), cx);
        let events = poll_sftp(id, &sftp, cx);
        let Some(server) = self.pane_mut(id).and_then(Pane::server_mut) else {
            return;
        };
        let name = server.info.display_name().to_string();
        let owner = Uuid::parse_str(&server.info.id).ok();
        files.pane.update(cx, |pane, cx| {
            pane.folder_owner = owner.map(FolderOwner::Host);
            pane.set_source_label(name.into(), cx);
            pane.set_loading(cx);
        });
        server.connection = Some(conn);
        server.sftp = Some(sftp);
        server.files = Some(files);
        server.was_connected = true;
        server._events = Some(events);
        let dir = server.last_dir.take().unwrap_or(home);
        self.navigate(id, dir, cx);
        self.sources_changed(cx);
    }

    fn server_ended(
        &mut self,
        id: PaneId,
        failure: Option<ConnectFailure>,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.pane_mut(id).and_then(Pane::server_mut) else {
            return;
        };
        let failure = failure.unwrap_or_else(|| ConnectFailure {
            entry_id: server.info.id.clone(),
            message: CONNECTION_CLOSED.to_string(),
            is_password_rejected: false,
            is_transient: true,
        });
        tracing::warn!(target: "flint::ssh", host = %server.info.display_name(), reason = %failure.message, "a pane of the SFTP tab lost its server");
        // A pane that never listed a folder has nothing to come back to.
        if let Some(files) = server.files.take() {
            let files = files.pane.read(cx);
            server.last_dir = files.is_listed().then(|| files.path.clone());
        }
        server.connection = None;
        server.sftp = None;
        server.host_key_prompt = None;
        server.auth_prompt = None;
        server.failure = Some(failure);
        self.fail_transfers_of(id, cx);
        self.sources_changed(cx);
    }

    /// A server that stays silent after a sleep is shown as lost.
    pub fn retry_after_wake(&mut self, cx: &mut Context<Self>) {
        for pane in &mut self.panes {
            let Some(conn) = pane.server_mut().and_then(|s| s.connection.clone()) else {
                continue;
            };
            cx.spawn(async move |_, cx| {
                if !is_alive_after_wake(&conn, cx).await {
                    // Ends `drive`, which waits on these events.
                    conn.subscribe_events().close();
                }
            })
            .detach();
        }
    }

    fn navigate(&mut self, id: PaneId, path: String, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_mut(id) else {
            return;
        };
        let sftp = pane.sftp();
        if let Some(files) = pane.files_mut() {
            files.pending = Some(path.clone());
        }
        match sftp {
            Some(sftp) => sftp.list_dir(path),
            None => self.list_local(id, path, cx),
        }
    }

    fn list_local(&self, id: PaneId, path: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let dir = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { load_local_entries(&dir) })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(entries) => this.listed(id, path, entries, cx),
                Err(e) => this.list_failed(id, path, e.to_string(), false, cx),
            })
            .ok();
        })
        .detach();
    }

    fn listed(
        &mut self,
        id: PaneId,
        path: String,
        entries: Vec<crate::ssh::FileEntry>,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.pane_mut(id).and_then(Pane::files_mut) else {
            return;
        };
        let is_awaited = files.pending.as_ref() == Some(&path);
        if is_awaited {
            files.pending = None;
        }
        files.pane.update(cx, |pane, cx| {
            if is_awaited {
                pane.set_entries(path, entries, cx);
            } else if pane.path == path {
                pane.refresh_entries(entries, cx);
            }
        });
    }

    fn list_failed(
        &mut self,
        id: PaneId,
        path: String,
        error: String,
        is_background: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.pane_mut(id).and_then(Pane::files_mut) else {
            return;
        };
        let shown = files.pane.read(cx).path.clone();
        let pending = files.pending.as_ref().map(std::path::Path::new);
        match list_failure_report(pending, &shown, &path, is_background) {
            ListFailureReport::InPane => {
                tracing::warn!(path, error, "folder could not be listed");
                files.pending = None;
                files
                    .pane
                    .update(cx, |pane, cx| pane.set_list_error(path, error, cx));
            }
            ListFailureReport::StatusLine => cx.emit(FilesViewEvent::Failed(error)),
            ListFailureReport::Silent => {}
        }
    }

    /// List `dir` again in every pane that shows it.
    fn reload(&self, place: &Place, dir: &str, cx: &mut Context<Self>) {
        for pane in &self.panes {
            let is_shown = pane.place().as_ref() == Some(place)
                && pane.files().is_some_and(|f| f.pane.read(cx).path == dir);
            if !is_shown {
                continue;
            }
            match pane.sftp() {
                Some(sftp) => sftp.list_dir(dir.to_string()),
                None => self.list_local(pane.id, dir.to_string(), cx),
            }
        }
    }

    /// Run a change to files off the main thread, then say how it went and
    /// list the folder again.
    fn run_op(
        &self,
        id: PaneId,
        op: impl std::future::Future<Output = anyhow::Result<()>> + 'static,
        done: &'static str,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = op.await;
            this.update(cx, |this, cx| {
                cx.emit(match result {
                    Ok(()) => FilesViewEvent::Status(done.to_string()),
                    Err(e) => FilesViewEvent::Failed(tr_error(&e)),
                });
                this.reload_after_op(id, cx);
            })
            .ok();
        })
        .detach();
    }

    fn reload_after_op(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(pane) = self.pane(id) else { return };
        let (Some(place), Some(files)) = (pane.place(), pane.files()) else {
            return;
        };
        let dir = files.pane.read(cx).path.clone();
        self.reload(&place, &dir, cx);
        // The pane shows a spinner since the user confirmed; only an awaited
        // listing takes it away.
        self.navigate(id, dir, cx);
    }

    fn on_pane_event(&mut self, id: PaneId, event: &FilePaneEvent, cx: &mut Context<Self>) {
        let Some(pane) = self.pane(id) else { return };
        let Some(files) = pane.files().map(|files| files.pane.clone()) else {
            return;
        };
        let sftp = pane.sftp();
        let executor = cx.background_executor().clone();
        match event {
            FilePaneEvent::NavigateTo(path) => self.navigate(id, path.clone(), cx),
            FilePaneEvent::SourcePickerRequested => {
                cx.emit(FilesViewEvent::SourcePickerRequested(id))
            }
            FilePaneEvent::CloseRequested => self.close_pane(id, cx),
            FilePaneEvent::EntryDropped(entry) => {
                let from = self.panes.iter().find(|pane| {
                    pane.files()
                        .is_some_and(|files| files.pane.entity_id() == entry.source)
                });
                if let Some(from) = from.and_then(Pane::place) {
                    self.request_transfers(from, entry.items.to_vec(), id, cx);
                }
            }
            FilePaneEvent::ExternalDropped(paths) => {
                let items = paths
                    .iter()
                    .map(|path| EntryRef {
                        path: path.to_string_lossy().into_owned(),
                        is_dir: path.is_dir(),
                    })
                    .collect();
                self.request_transfers(Place::Local, items, id, cx);
            }
            FilePaneEvent::TransferRequested { paths } => {
                let (Some(from), Some(to)) = (pane.place(), self.target_of(id)) else {
                    cx.emit(FilesViewEvent::Failed(
                        tr("Open a folder in another pane first. The files go there.").into(),
                    ));
                    return;
                };
                let listing = files.read(cx);
                let items = paths
                    .iter()
                    .map(|path| EntryRef {
                        path: path.clone(),
                        is_dir: listing.entry_at(path).is_some_and(|entry| entry.is_dir),
                    })
                    .collect();
                self.request_transfers(from, items, to, cx);
            }
            FilePaneEvent::CopyRequested { items } => {
                self.copied = pane.place().map(|place| (place, items.clone()));
                cx.emit(FilesViewEvent::Status(crate::trn!(
                    items.len(),
                    "Copied {count} item",
                    "Copied {count} items"
                )));
            }
            FilePaneEvent::PasteRequested => self.paste(id, cx),
            FilePaneEvent::PreviewRequested {
                path,
                limit,
                is_after_move,
            } => {
                let (path, limit) = (path.clone(), *limit);
                let read = async move {
                    match sftp {
                        Some(sftp) => sftp.read_head(path, limit).await,
                        None => executor.spawn(read_local_head(path, limit)).await,
                    }
                };
                load_preview(&files, *is_after_move, read, cx);
            }
            FilePaneEvent::CreateDir { path } => {
                let path = path.clone();
                let op = async move {
                    match sftp {
                        Some(sftp) => sftp.make_dir(path).await,
                        None => Ok(std::fs::create_dir(path)?),
                    }
                };
                self.run_op(id, op, tr("Folder created"), cx);
            }
            FilePaneEvent::CreateFile { path } => {
                let path = path.clone();
                let op = async move {
                    match sftp {
                        Some(sftp) => create_remote_file(sftp, path).await,
                        None => Ok(std::fs::File::create_new(path).map(drop)?),
                    }
                };
                self.run_op(id, op, tr("File created"), cx);
            }
            FilePaneEvent::Rename { from, to } => {
                let (from, to) = (from.clone(), to.clone());
                let op = async move {
                    match sftp {
                        Some(sftp) => sftp.rename(from, to).await,
                        None => Ok(std::fs::rename(from, to)?),
                    }
                };
                self.run_op(id, op, tr("Renamed"), cx);
            }
            FilePaneEvent::Duplicate { from, to } => {
                let item = EntryRef {
                    path: from.clone(),
                    is_dir: false,
                };
                self.copy_within(id, vec![(item, to.clone())], cx);
            }
            FilePaneEvent::MoveInto { items, dir } => {
                let (items, dir) = (items.clone(), dir.clone());
                let op = async move {
                    match sftp {
                        Some(sftp) => move_remote_items(sftp, items, dir).await,
                        None => executor
                            .spawn(async move { move_local_items(&items, &dir) })
                            .await
                            .map_err(anyhow::Error::msg),
                    }
                };
                self.run_op(id, op, tr("Moved"), cx);
            }
            FilePaneEvent::Delete { items } => {
                let items = items.clone();
                let done = match &sftp {
                    Some(_) => tr("Deleted"),
                    None => tr(MOVED_TO_TRASH),
                };
                let op = async move {
                    match sftp {
                        Some(sftp) => delete_remote_items(sftp, items).await,
                        None => executor
                            .spawn(async move { delete_local_items(&items, move_to_trash) })
                            .await
                            .map_err(anyhow::Error::msg),
                    }
                };
                self.run_op(id, op, done, cx);
            }
            FilePaneEvent::Chmod { paths, mode } => {
                if let Some(sftp) = sftp {
                    let op = set_remote_mode(sftp, paths.clone(), *mode);
                    self.run_op(id, op, tr("Permissions updated"), cx);
                }
            }
            FilePaneEvent::ExternalDragUnavailable {
                name,
                reason: Some(reason),
            } => cx.emit(FilesViewEvent::Failed(trf!(
                "Can't drag out {name}: {reason}",
                name = name,
                reason = reason
            ))),
            // Files are opened and edited in the server's own tab.
            FilePaneEvent::ExternalDragUnavailable { reason: None, .. }
            | FilePaneEvent::PathChanged
            | FilePaneEvent::FileSelected { .. }
            | FilePaneEvent::DragStarted(_)
            | FilePaneEvent::HoverEntry(_)
            | FilePaneEvent::OpenFile(_)
            | FilePaneEvent::EditInFlint(_)
            | FilePaneEvent::EditInTerminal(_)
            | FilePaneEvent::RequestOpenWith(_)
            | FilePaneEvent::CdTerminalHere(_)
            | FilePaneEvent::TerminalFolderRequested
            | FilePaneEvent::OpenAsRootRequested
            | FilePaneEvent::LeaveRootRequested => {}
        }
    }

    fn copy_within(&self, id: PaneId, pairs: Vec<(EntryRef, String)>, cx: &mut Context<Self>) {
        let sftp = self.pane(id).and_then(Pane::sftp);
        let executor = cx.background_executor().clone();
        let op = async move {
            match sftp {
                Some(sftp) => copy_remote_items(sftp, pairs).await,
                None => executor
                    .spawn(async move { copy_local_items(&pairs) })
                    .await
                    .map_err(anyhow::Error::msg),
            }
        };
        self.run_op(id, op, tr("Copied"), cx);
    }

    fn answer_host_key(&mut self, id: PaneId, is_accepted: bool, cx: &mut Context<Self>) {
        let Some(server) = self.pane_mut(id).and_then(Pane::server_mut) else {
            return;
        };
        let Some(prompt) = server.host_key_prompt.take() else {
            return;
        };
        if is_accepted {
            let mut route = server.route.lock().expect("route mutex");
            trust_host_key(&mut route, &prompt.entry_id, &prompt.fingerprint);
            cx.emit(FilesViewEvent::HostKeyAccepted {
                entry_id: prompt.entry_id.clone(),
                fingerprint: prompt.fingerprint.clone(),
            });
        }
        prompt.answer(is_accepted);
        self.after_prompt(id, is_accepted, cx);
    }

    fn answer_auth(&mut self, id: PaneId, is_submitted: bool, cx: &mut Context<Self>) {
        let server = self.pane_mut(id).and_then(Pane::server_mut);
        let Some(prompt) = server.and_then(|server| server.auth_prompt.take()) else {
            return;
        };
        prompt.answer(is_submitted, cx);
        self.after_prompt(id, is_submitted, cx);
    }

    fn after_prompt(&mut self, id: PaneId, goes_on: bool, cx: &mut Context<Self>) {
        if goes_on {
            self.focus_pending = Some(id);
            cx.notify();
        } else {
            self.set_source(id, Source::Empty, cx);
        }
    }
}

/// Follow a server pane's connection until it ends.
async fn drive(conn: SshConnection, id: PaneId, this: &WeakEntity<FilesView>, cx: &mut AsyncApp) {
    let events = conn.subscribe_events();
    while let Ok(event) = events.recv().await {
        let handled = match event {
            SshConnectionEvent::Connected => {
                let opened = conn.open_sftp().await;
                let is_open = opened.is_ok();
                let result = this.update(cx, |this, cx| match opened {
                    Ok((sftp, home)) => this.connected(id, conn.clone(), sftp, home, cx),
                    Err(e) => {
                        let message = trf!("Could not open SFTP: {error}", error = tr_error(&e));
                        let entry_id = this.server_id(id);
                        let failure = ConnectFailure {
                            entry_id,
                            message,
                            is_password_rejected: false,
                            is_transient: true,
                        };
                        this.server_ended(id, Some(failure), cx);
                    }
                });
                // Without SFTP the connection is of no use; returning closes it.
                if !is_open {
                    return;
                }
                result
            }
            SshConnectionEvent::AuthFailed { entry_id, error } => {
                this.update(cx, |this, cx| {
                    let Some(server) = this.pane_mut(id).and_then(Pane::server_mut) else {
                        return;
                    };
                    let hop = {
                        let route = server.route.lock().expect("route mutex");
                        hop_identity(&route, &server.info, &entry_id)
                    };
                    let failure = ConnectFailure {
                        message: failure_message(&error, &hop),
                        is_password_rejected: matches!(error, AuthError::WrongPassword),
                        is_transient: matches!(error, AuthError::ConnectionFailed(_)),
                        entry_id,
                    };
                    this.server_ended(id, Some(failure), cx);
                })
                .ok();
                return;
            }
            SshConnectionEvent::HostKeyPrompt(prompt) => this.update(cx, |this, cx| {
                if let Some(server) = this.pane_mut(id).and_then(Pane::server_mut) {
                    server.host_key_prompt = Some(HostKeyPromptState::new(prompt));
                }
                cx.notify();
            }),
            SshConnectionEvent::HostKeyTrusted {
                entry_id,
                fingerprint,
            } => this.update(cx, |this, cx| {
                if let Some(server) = this.pane_mut(id).and_then(Pane::server_mut) {
                    let mut route = server.route.lock().expect("route mutex");
                    trust_host_key(&mut route, &entry_id, &fingerprint);
                }
                cx.emit(FilesViewEvent::HostKeyAccepted {
                    entry_id,
                    fingerprint,
                });
            }),
            SshConnectionEvent::AuthPrompt(prompt) => this.update(cx, |this, cx| {
                if let Some(server) = this.pane_mut(id).and_then(Pane::server_mut) {
                    server.auth_prompt = Some(AuthPromptState::new(prompt));
                }
                cx.notify();
            }),
            SshConnectionEvent::WaitingForCode { .. } => this.update(cx, |this, cx| {
                let host = this.pane(id).map(Pane::label).unwrap_or_default();
                cx.emit(FilesViewEvent::Status(trf!(
                    "{host}: waiting for the next one-time code",
                    host = host
                )));
            }),
            // Nothing starts a forward or a shell on this connection.
            SshConnectionEvent::ForwardChanged { .. } | SshConnectionEvent::X11Failed { .. } => {
                Ok(())
            }
            SshConnectionEvent::Disconnected => break,
        };
        if handled.is_err() {
            return;
        }
    }
    this.update(cx, |this, cx| this.server_ended(id, None, cx))
        .ok();
}

fn poll_sftp(id: PaneId, sftp: &SftpHandle, cx: &mut Context<FilesView>) -> Task<()> {
    let events = sftp.subscribe();
    cx.spawn(async move |this, cx| {
        while let Ok(event) = events.recv().await {
            let handled = this.update(cx, |this, cx| match event {
                SftpEvent::DirListed { path, entries }
                | SftpEvent::PrefetchComplete { path, entries } => {
                    this.listed(id, path, entries, cx)
                }
                SftpEvent::ListFailed {
                    path,
                    error,
                    is_background,
                } => this.list_failed(id, path, error, is_background, cx),
                SftpEvent::TransferProgress {
                    id: Some(transfer),
                    done,
                    total,
                    ..
                } => this.transfer_moved(transfer, done, total, cx),
                SftpEvent::TransferWaiting { id, is_waiting } => {
                    this.transfer_waits(id, is_waiting, cx)
                }
                SftpEvent::TransferFinished { id, outcome, .. } => {
                    this.transfer_ended(id, outcome, cx)
                }
                SftpEvent::Error(message) => cx.emit(FilesViewEvent::Failed(message)),
                // `TransferFinished` says it all, and `drive` hears of a lost connection.
                SftpEvent::TransferProgress { id: None, .. }
                | SftpEvent::DownloadComplete { .. }
                | SftpEvent::UploadComplete { .. }
                | SftpEvent::Disconnected => {}
            });
            if handled.is_err() {
                return;
            }
        }
        this.update(cx, |this, cx| {
            let is_up = this.pane(id).and_then(Pane::sftp).is_some();
            if is_up {
                this.server_ended(id, None, cx);
            }
        })
        .ok();
    })
}

impl FilesView {
    fn server_id(&self, id: PaneId) -> String {
        match self.pane(id).and_then(Pane::place) {
            Some(Place::Server(id)) => id,
            _ => String::new(),
        }
    }

    fn prepare_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        for pane in &mut self.panes {
            let id = pane.id;
            let Some(server) = pane.server_mut() else {
                continue;
            };
            if let Some(prompt) = &mut server.host_key_prompt {
                prompt.focus_card(window, cx);
            }
            if let Some(prompt) = &mut server.auth_prompt {
                for input in prompt.make_inputs(window, cx) {
                    cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
                        if let InputEvent::PressEnter { .. } = event {
                            this.answer_auth(id, true, cx);
                        }
                    })
                    .detach();
                }
            }
            let is_rejected = server
                .failure
                .as_ref()
                .is_some_and(|failure| failure.is_password_rejected);
            if is_rejected && server.password_input.is_none() {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .placeholder(tr("New password"))
                });
                input.update(cx, |input, cx| input.focus(window, cx));
                cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.retry(id, cx);
                    }
                })
                .detach();
                server.password_input = Some(input);
            }
        }
    }

    /// The title row of the tab: its name and the button for one more pane.
    pub fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(rems_from_px(10.))
            .items_center()
            .child(
                crate::ui::window_chrome::drag_region("sftp-title-drag")
                    .min_w(rems_from_px(22.))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_size(rems_from_px(15.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(cx.theme().foreground)
                            .child("SFTP"),
                    ),
            )
            .child(
                controls::quiet_button("sftp-add-pane", tr("Add pane"))
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, _, cx| this.add_pane(cx))),
            )
            .into_any_element()
    }

    fn offered_hosts(&self, cx: &App) -> Vec<ServerEntrySummary> {
        let vault = self.vault_state.read(cx).manager();
        let mut hosts = vault
            .and_then(|vault| vault.list_entries().ok())
            .unwrap_or_default();
        hosts.retain(|host| !hidden_hosts::is_hidden(host.id, cx));
        hosts.sort_by_key(|host| std::cmp::Reverse(host.last_opened_at));
        hosts.truncate(OFFERED_HOSTS);
        hosts
    }

    fn render_pane(&self, pane: &Pane, cx: &mut Context<Self>) -> AnyElement {
        if let Some(files) = pane.files() {
            return files.pane.clone().into_any_element();
        }
        let id = pane.id;
        let pick: SourcePillClick = Box::new(
            cx.listener(move |_, _, _, cx| cx.emit(FilesViewEvent::SourcePickerRequested(id))),
        );
        let kind = PaneKind::Peer;
        let header = h_flex()
            .h(rems_from_px(36.))
            .flex_none()
            .pl(rems_from_px(14.))
            .pr(rems_from_px(10.))
            .items_center()
            .justify_between()
            .child(source_pill(
                source_icon(kind),
                pane.label(),
                self.active() == Some(id),
                Some(pick),
                cx,
            ))
            .when(self.panes.len() > 1, |el| {
                el.child(
                    controls::icon_button("sftp-close-pane", Icon::new(IconName::Close), false, cx)
                        .tooltip(|window, cx| Tooltip::new(tr("Close pane")).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.close_pane(id, cx))),
                )
            });
        let body = match &pane.source {
            Source::Server(server) => self.render_server_state(id, server, cx),
            _ => self.render_choice(id, cx),
        };
        v_flex()
            .size_full()
            .relative()
            .track_focus(&pane.focus)
            .key_context(KEY_CONTEXT)
            .child(header)
            .child(body)
            .children(self.render_prompt(pane, cx))
            .into_any_element()
    }

    /// What an empty pane offers: this computer, the hosts used last, all of them.
    fn render_choice(&self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        let row = |row_id: SharedString, icon: AnyElement, name: SharedString, note: String| {
            controls::list_row(row_id, false)
                .w_full()
                .gap(rems_from_px(10.))
                .child(icon)
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    div()
                        .max_w(gpui::relative(0.5))
                        .truncate()
                        .text_size(rems_from_px(12.))
                        .text_color(theme::text_dim())
                        .child(note),
                )
        };
        let local = row(
            "sftp-local".into(),
            Icon::empty()
                .path(source_icon(PaneKind::Local))
                .size(rems_from_px(15.))
                .text_color(theme::muted_gray())
                .into_any_element(),
            tr("This computer").into(),
            String::new(),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.show_local(id, cx)));
        let hosts: Vec<_> = self
            .offered_hosts(cx)
            .into_iter()
            .map(|entry| {
                let host = entry.id;
                let name = match entry.label.is_empty() {
                    true => entry.host.clone(),
                    false => entry.label.clone(),
                };
                let os = entry.os.as_deref();
                let icon = host_glyph(os, 15., sidebar_glyph_color(os, true, true));
                row(
                    format!("sftp-host-{host}").into(),
                    icon.into_any_element(),
                    name.into(),
                    format!("{}@{}", entry.username, entry.host),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(FilesViewEvent::ConnectRequested { pane: id, host })
                }))
            })
            .collect();
        let all = controls::quiet_button("sftp-all-hosts", tr("All hosts\u{2026}")).on_click(
            cx.listener(move |_, _, _, cx| cx.emit(FilesViewEvent::SourcePickerRequested(id))),
        );
        v_flex()
            .id("sftp-choice")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(rems_from_px(16.))
            .py(rems_from_px(24.))
            .items_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems_from_px(360.))
                    .gap(rems_from_px(2.))
                    .child(
                        div()
                            .px(rems_from_px(8.))
                            .pb(rems_from_px(8.))
                            .text_size(rems_from_px(15.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(tr("What should this pane show?")),
                    )
                    .child(local)
                    .children(hosts)
                    .child(
                        h_flex()
                            .pt(rems_from_px(10.))
                            .px(rems_from_px(8.))
                            .child(all),
                    ),
            )
            .into_any_element()
    }

    fn render_server_state(
        &self,
        id: PaneId,
        server: &Server,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = server.info.display_name();
        let Some(failure) = &server.failure else {
            let cancel = controls::quiet_button("sftp-cancel", tr("Cancel")).on_click(
                cx.listener(move |this, _, _, cx| this.set_source(id, Source::Empty, cx)),
            );
            return v_flex()
                .flex_1()
                .justify_center()
                .child(controls::placeholder(
                    Spinner::new().color(theme::muted_gray()),
                    trf!("Connecting to {name}\u{2026}", name = name),
                    format!("{}@{}", server.info.username, server.info.host),
                    vec![cancel.into_any_element()],
                ))
                .into_any_element();
        };
        let retry_label = match server.was_connected {
            true => tr("Reconnect"),
            false => tr("Retry"),
        };
        let field = server.password_input.as_ref().map(|input| {
            div()
                .w(rems_from_px(260.))
                .pb(rems_from_px(8.))
                .child(controls::text_field(input))
        });
        let text = v_flex()
            .items_center()
            .gap(rems_from_px(12.))
            .child(capitalize_first(&tr_error(&failure.message)))
            .children(field);
        let retry = controls::primary_button("sftp-retry", retry_label)
            .on_click(cx.listener(move |this, _, _, cx| this.retry(id, cx)));
        let icon = Icon::new(IconName::TriangleAlert)
            .size(rems_from_px(22.))
            .text_color(cx.theme().danger);
        v_flex()
            .flex_1()
            .justify_center()
            .px(rems_from_px(16.))
            .child(controls::placeholder(
                icon,
                peer_failure_title(server.was_connected, name),
                text,
                vec![retry.into_any_element()],
            ))
            .into_any_element()
    }

    fn render_prompt(&self, pane: &Pane, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Source::Server(server) = &pane.source else {
            return None;
        };
        let (id, this) = (pane.id, cx.weak_entity());
        let hop = |entry_id: &str| {
            let route = server.route.lock().expect("route mutex");
            hop_identity(&route, &server.info, entry_id)
        };
        let card = if let Some(prompt) = &server.host_key_prompt {
            let on_answer: AnswerHandler = Rc::new(move |is_accepted, _, cx| {
                this.update(cx, |this, cx| this.answer_host_key(id, is_accepted, cx))
                    .ok();
            });
            host_key_card(
                prompt,
                hop(&prompt.entry_id).name_and_address(),
                on_answer,
                cx,
            )
        } else {
            let prompt = server.auth_prompt.as_ref()?;
            let on_answer: AnswerHandler = Rc::new(move |is_submitted, _, cx| {
                this.update(cx, |this, cx| this.answer_auth(id, is_submitted, cx))
                    .ok();
            });
            let target = server.info.display_name();
            auth_prompt_card(prompt, &hop(&prompt.entry_id), target, on_answer, cx)
        };
        Some(
            modal_overlay(cx.theme().overlay)
                .child(card)
                .into_any_element(),
        )
    }
}

impl Render for FilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_fields(window, cx);
        self.follow_focus(window, cx);
        let panes: Vec<_> = self
            .panes
            .iter()
            .enumerate()
            .map(|(ix, pane)| {
                div()
                    // File lists of one kind share their element ids.
                    .id(("sftp-pane", pane.id as usize))
                    .flex_1()
                    .min_w(rems_from_px(MIN_PANE_WIDTH))
                    .h_full()
                    .when(ix > 0, |el| {
                        el.border_l(rems_from_px(theme::border_width()))
                            .border_color(theme::seam())
                    })
                    .child(self.render_pane(pane, cx))
            })
            .collect();
        v_flex()
            .size_full()
            .relative()
            .child(crate::ui::servers_view::list_backdrop(
                Preferences::is_sidebar_beside_tabs(cx),
            ))
            .on_action(cx.listener(Self::on_switch_pane))
            .child(
                h_flex()
                    .id("sftp-panes")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_stretch()
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .children(panes),
            )
            .children(self.render_transfers(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_goes_to_the_pane_used_last() {
        assert_eq!(copy_target(&[1, 2, 3], &[3, 2, 1], 1), Some(2));
        assert_eq!(copy_target(&[1, 2, 3], &[2, 3, 1], 1), Some(3));
        // One that is closed or shows no files is passed over.
        assert_eq!(copy_target(&[1, 3], &[3, 2, 1], 1), Some(3));
    }

    #[test]
    fn a_copy_goes_to_the_neighbour_when_no_other_pane_was_used() {
        assert_eq!(copy_target(&[1, 2, 3], &[1], 1), Some(2));
        assert_eq!(copy_target(&[1, 2, 3], &[3], 3), Some(2));
        assert_eq!(copy_target(&[1], &[1], 1), None);
    }
}
