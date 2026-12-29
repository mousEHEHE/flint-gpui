use gpui::prelude::*;
use gpui::{
    div, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    Subscription, Task, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    spinner::Spinner,
    v_flex, ActiveTheme as _, Sizable as _,
};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use zeroize::Zeroizing;

use crate::connection::Connection;
use crate::core_errors::tr_error;
use crate::file_associations::SharedFileAssociations;
use crate::file_edit::{FileEditSession, SyncState};
use crate::file_open::OpenError;
use crate::i18n::tr;
use crate::preferences::{FolderOwner, Preferences, TerminalPosition};
use crate::ssh::{
    CancelFlag, DownloadResult, FileEntry, FileHead, SftpEvent, SftpHandle, StageItem,
    TransferOutcome,
};
use crate::theme;
use crate::transfer_resume::TransferCheckpoint;
use crate::ui::file_editor::{FileEditor, FileEditorEvent};
use crate::ui::file_pane::{
    duplicate_name, move_destination, source_icon, source_pill, DraggedEntry, EntryRef, FilePane,
    FilePaneEvent, PaneKind, RootMode, SourcePillClick, StagedFile, SyncIndicator,
};
use crate::ui::file_pane_keys::{pane_command, PaneCommand, SwitchPane, KEY_CONTEXT};
use crate::ui::file_text::{NotEditable, EDIT_MAX_BYTES};
use crate::ui::kept_transfers::{self, KeptTransfers};
use crate::ui::server_session::capitalize_first;
use crate::ui::transfer_conflict::{
    free_name, ConflictChoice, Endpoint, FileFacts, TransferConflict,
};
use crate::ui::{controls, rems_from_px};
use crate::vault::paused_transfers::PausedTransfer;
use crate::{key, trf, trn};

const MAX_VISITED: usize = 50;
/// Past this many cached folders, only the visited ones, their children and
/// the folders above them stay.
const DIR_CACHE_MAX: usize = 300;
/// Per-file ceiling on the copies made speculatively when a directory is
/// listed or a file is hovered. Bigger files still stage on click or a first drag.
const DRAGOUT_PREFETCH_MAX_FILE: u64 = 1024 * 1024;
/// Total bytes one directory listing may spend warming drag-out copies. This is
/// bandwidth spent on files that may never be dragged anywhere, so it is a
/// budget rather than a per-file rule.
const DRAGOUT_PREFETCH_BUDGET: u64 = 4 * 1024 * 1024;
/// A folder of many tiny or empty files would fit the byte budget with
/// thousands of copies, each with its own setup on the UI thread.
const DRAGOUT_PREFETCH_MAX_FILES: usize = 64;
/// What a tiny file counts against the budget: it costs a round trip and a
/// file on disk even when it holds no bytes.
const DRAGOUT_PREFETCH_MIN_COST: u64 = 4 * 1024;
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
/// How many folders above the one on screen are listed ahead. Going up is a
/// likely next step; far up a deep path, folders are rarely visited and can
/// be big.
const PREFETCHED_ANCESTORS: usize = 8;
/// Progress text changes faster than it can be read, and each change redraws
/// the whole window.
const STATUS_PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
/// How many of the last visited folders the timer lists again. Older ones
/// are listed again when the user goes back to them.
const REFRESH_RECENT: usize = 10;
/// A preview reached with the arrows waits this long before it reads, so
/// passing over rows costs nothing.
const PREVIEW_MOVE_DELAY: Duration = Duration::from_millis(120);

pub enum BrowserEvent {
    StatusChanged(String),
    /// How far a transfer is. Comes often, so it never covers a failure.
    /// `is_task`: the session lists this transfer itself.
    Progress {
        text: String,
        is_task: bool,
    },
    Error(String),
    ConflictDetected {
        local: PathBuf,
    },
    /// The user opened a file whose local copy needs an answer first. Without
    /// `reopened` it is the sync conflict of `local`, which is still open.
    ReopenQuestion {
        local: PathBuf,
        reopened: Option<ReopenedFile>,
    },
    /// A transfer would land on a name that is taken. The session asks the
    /// user; the conflict itself waits in the browser.
    TransferConflict,
    /// Double-click failed with NoHandler, or user right-clicked "Open With...".
    /// App discovery and picker display are handled by app_view.
    RequestPickerForFile {
        extension: String,
        local: PathBuf,
    },
    /// A tracked transfer was queued, and the session lists it in the tasks
    /// popover. Setting `cancel` aborts it between chunks.
    /// `route` names the servers when the session's own does not say it all:
    /// both ends of a copy, or the left server of an upload or a download.
    /// `uses_session` is false for a transfer that only uses the left server,
    /// which goes on when the session's own connection drops.
    TransferStarted {
        id: u64,
        name: String,
        kind: TransferKind,
        route: Option<String>,
        uses_session: bool,
        cancel: CancelFlag,
    },
    /// Throttled byte progress for a tracked transfer (`total` 0 = unknown).
    TransferProgress {
        id: u64,
        done: u64,
        total: u64,
    },
    /// A tracked transfer waits for a free slot, or has just left the queue.
    TransferWaiting {
        id: u64,
        is_waiting: bool,
    },
    /// A tracked transfer stopped on request and can go on later.
    TransferPaused {
        id: u64,
    },
    /// Terminal state of a tracked transfer.
    TransferFinished {
        id: u64,
        outcome: TransferOutcome,
    },
    /// The local and/or remote pane navigated to a new folder. Persisted per
    /// host so a restart or reconnect reopens these folders.
    PathsChanged {
        local: String,
        remote: String,
    },
    /// The user asked for the session's shell to change into this remote folder.
    CdTerminalHere(String),
    /// Edit this remote file in a new terminal tab of the session.
    EditInTerminal(String),
    /// The user wants to see the folder the session's shell is in.
    TerminalFolderRequested,
    /// The user wants the session's pane to work as root.
    OpenAsRootRequested,
    /// Leaving root would leave these edits, which could not be saved, on this computer.
    LeaveRootQuestion {
        failed: Vec<String>,
    },
    /// The user wants to choose what the left pane shows.
    LeftSourcePickerRequested,
    /// Connect to the left server again, with a new password if one was typed.
    PeerRetryRequested {
        password: Option<Zeroizing<String>>,
    },
    /// Put this computer back in the left pane.
    UseLocalRequested,
}

/// What the user opens a file of the host with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenWith {
    /// The app its type is set to.
    UsualApp,
    /// An app the user picks now.
    PickedApp,
    /// The built-in editor.
    Editor,
}

/// A file whose local copy differs from the host's, as it was when found.
#[derive(Clone)]
pub struct ReopenedFile {
    remote: String,
    remote_mtime: Option<u32>,
    local_mtime: Option<std::time::SystemTime>,
    opens_with: OpenWith,
}

pub struct PreservedFiles {
    pub count: usize,
    pub cache_root: PathBuf,
}

/// Folders the SFTP panes were showing, captured before a drop so an automatic
/// reconnect can land the user back in the same local + remote directories.
/// A left server needs none: its pane moves to the new browser as it is (see
/// [`LeftServerCarry`]).
#[derive(Clone, Debug)]
pub struct RestorePaths {
    pub local: String,
    pub remote: String,
}

/// Which half of the browser a server pane sits in. The right one is always
/// the session's own server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
}

/// Everything the browser keeps per server.
struct RemoteSide {
    connection: Connection,
    pane: Entity<FilePane>,
    primary: SftpHandle,
    prefetch: Option<SftpHandle>,
    dir_cache: HashMap<PathBuf, Vec<FileEntry>>,
    in_flight: HashSet<PathBuf>,
    pending_navigation: Option<PathBuf>,
    visited_paths: VecDeque<PathBuf>,
    hovering_path: Option<String>,
    pending_hover_task: Option<Task<()>>,
    /// How many deletes, renames and the like run on this server right now.
    /// Shared with those operations, which outlive a side that is dropped.
    running_ops: Rc<Cell<usize>>,
    /// Set while `primary` belongs to root. Only the session's own side can be.
    signed_in: Option<SignedInChannels>,
    // Held, not detached: a side that is dropped must stop listening.
    _poll_tasks: Vec<Task<()>>,
    _subscription: Subscription,
}

/// The channels of the user who signed in, put aside while the pane works as root.
struct SignedInChannels {
    primary: SftpHandle,
    prefetch: Option<SftpHandle>,
    /// Late listings would show what that user sees, and unread ones block the workers.
    _ignoring: Vec<Task<()>>,
}

/// The left server's pane, SFTP channels and running transfers, taken out of
/// a browser the session is about to replace. Its connection outlived the
/// session's own, so the next browser goes on with all of it: the folder, the
/// selection and an upload in flight stay as they are.
pub struct LeftServerCarry {
    remote: RemoteSide,
    transfers: HashMap<u64, LiveTransfer>,
    ended_early: HashSet<u64>,
}

/// A server shown in the left pane instead of the local disk.
struct PeerSlot {
    connection: Connection,
    state: PeerSlotState,
}

enum PeerSlotState {
    Connecting,
    Failed {
        /// The link was up and dropped, as opposed to never getting in.
        was_connected: bool,
        message: String,
        is_password_rejected: bool,
    },
    Ready(RemoteSide),
}

/// Which way a tracked transfer moves its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferKind {
    Upload,
    Download,
    /// From one server to the other, through this computer.
    Copy,
}

impl TransferKind {
    fn done_status(self) -> &'static str {
        match self {
            Self::Upload => tr("Upload complete"),
            Self::Download => tr("Download complete"),
            Self::Copy => tr("Copy complete"),
        }
    }
}

/// What a transfer reads: a path on this computer or on one of the servers.
enum Source {
    Local(PathBuf),
    Server(Side, String),
}

impl Source {
    fn at(endpoint: Endpoint, path: &str) -> Self {
        match endpoint {
            Endpoint::Local => Self::Local(PathBuf::from(path)),
            Endpoint::Server(side) => Self::Server(side, path.to_string()),
        }
    }

    fn endpoint(&self) -> Endpoint {
        match self {
            Self::Local(_) => Endpoint::Local,
            Self::Server(side, _) => Endpoint::Server(*side),
        }
    }

    fn path(&self) -> String {
        match self {
            Self::Local(path) => path.to_string_lossy().into_owned(),
            Self::Server(_, path) => path.clone(),
        }
    }

    /// The last part of the path, which the copy is named after.
    fn name(&self) -> Option<String> {
        match self {
            Self::Local(path) => path.file_name().map(|n| n.to_string_lossy().into_owned()),
            Self::Server(_, path) => path
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .map(str::to_string),
        }
    }
}

/// A tracked transfer the worker has not reported the end of.
struct LiveTransfer {
    kind: TransferKind,
    from: Endpoint,
    to: Endpoint,
    /// What is sent, for a retry.
    source_path: String,
    /// The servers of both ends. A retry needs them to be connected again.
    servers: (Option<String>, Option<String>),
    /// The folder at `to` it writes into, and the name it writes.
    target_dir: String,
    name: String,
    cancel: CancelFlag,
    /// What has arrived. Stays empty for a copy between servers.
    checkpoint: TransferCheckpoint,
    /// Goes on from what an earlier run left.
    is_resumed: bool,
    is_paused: bool,
}

impl LiveTransfer {
    /// True when the server on `side` is one end of the transfer.
    fn uses(&self, side: Side) -> bool {
        is_end_of_transfer(side, self.from, self.to)
    }

    /// Only one between this computer and the session's own host goes on after a new start.
    fn can_be_kept(&self) -> bool {
        let is_with_host = matches!(
            (self.from, self.to),
            (Endpoint::Local, Endpoint::Server(Side::Right))
                | (Endpoint::Server(Side::Right), Endpoint::Local)
        );
        is_with_host && !self.cancel.load(Ordering::Relaxed)
    }

    fn for_file(&self, host: uuid::Uuid) -> PausedTransfer {
        PausedTransfer {
            host,
            is_upload: self.from == Endpoint::Local,
            source_path: self.source_path.clone(),
            target_dir: self.target_dir.clone(),
            name: self.name.clone(),
            checkpoint: self.checkpoint.save(),
        }
    }

    /// A cancel that came with the pause wins.
    fn is_pausing(&self) -> bool {
        self.checkpoint.is_pause_requested() && !self.cancel.load(Ordering::Relaxed)
    }
}

/// Transfer ids are unique in the whole app, so a task of a browser that was
/// rebuilt on reconnect is never mistaken for a new one.
static NEXT_TRANSFER_ID: AtomicU64 = AtomicU64::new(1);

pub struct SftpBrowser {
    _refresh_task: Task<()>,
    /// When transfer progress last went to the status bar, see
    /// `STATUS_PROGRESS_INTERVAL`.
    progress_shown_at: Option<std::time::Instant>,
    /// Tracked by the left half while it shows a placeholder, not a pane.
    focus_handle: FocusHandle,
    /// On the session's server.
    home_dir: String,
    local_pane: Entity<FilePane>,
    right: RemoteSide,
    peer: Option<PeerSlot>,
    /// The password field of a left server that rejected its password.
    /// Created on the first render that shows it, which has the `Window`.
    peer_password_input: Option<Entity<InputState>>,
    /// What the left half tracked focus with before its source changed. The
    /// next render has the `Window` to see whether the keys were there. The
    /// old password field is kept until then: focus in a dropped field is
    /// forgotten.
    left_focus_before_change: Option<(FocusHandle, Option<Entity<InputState>>)>,
    /// Tracked transfers that are still running, by id.
    transfers: HashMap<u64, LiveTransfer>,
    /// Failed, canceled and paused transfers that can be started again, by id.
    stopped_transfers: HashMap<u64, LiveTransfer>,
    /// The ones of both that `KeptTransfers` has on file.
    kept_ids: BTreeSet<u64>,
    /// What Cmd+C took, and the pane it was shown in.
    copied: Option<(gpui::EntityId, Vec<EntryRef>)>,
    /// The session's own connection ended. This browser stays on screen until
    /// the session is connected again, and nothing may start on the right
    /// server in the meantime.
    is_session_down: bool,
    /// Transfers that were ended as failed when their other server went
    /// away, while the worker of the server they write to still runs. Its
    /// late report lists that pane again: part of a folder may have arrived.
    ended_early: HashSet<u64>,
    in_flight_downloads: HashSet<PathBuf>,
    open_files: HashMap<PathBuf, FileEditSession>,
    /// The built-in editor, shown in place of the panes.
    editor: Option<(Entity<FileEditor>, Subscription)>,
    /// It was just opened and takes the keys if the file list has them.
    is_editor_new: bool,
    /// "Save as root" was pressed in the editor.
    is_root_save_asked: bool,
    file_associations: SharedFileAssociations,
    /// The listing of a local folder in flight. A newer one replaces it, so
    /// a slow folder never lands after the one asked for last.
    local_load_task: Option<Task<()>>,
    /// The single-file staging fetch in flight, if any. Holding it here means a
    /// new one replaces the old rather than racing it.
    dragout_task: Option<Task<()>>,
    /// The remote path `dragout_task` fetches, and the flag that stops it.
    dragout_staging: Option<(String, CancelFlag)>,
    /// The whole-directory staging fetch in flight, kept apart from
    /// `dragout_task` so the two never cancel each other.
    dragout_batch_task: Option<Task<()>>,
    /// Folders last announced via [`BrowserEvent::PathsChanged`], so a re-list of
    /// the same directory (refresh, file op) doesn't re-announce and re-persist.
    persisted_local: String,
    persisted_remote: String,
    /// Transfers held back because their target name is taken, oldest first.
    /// The front one is the one the dialog shows.
    transfer_conflicts: VecDeque<TransferConflict>,
    next_conflict_id: u64,
    /// The "do the same for the others" checkbox of the conflict dialog.
    pub is_conflict_choice_for_all: bool,
}

impl EventEmitter<BrowserEvent> for SftpBrowser {}

impl Focusable for SftpBrowser {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl RemoteSide {
    /// Build the pane for a server and ask for its first listing.
    fn open(
        side: Side,
        connection: Connection,
        primary: SftpHandle,
        prefetch: Option<SftpHandle>,
        start_dir: String,
        cx: &mut Context<SftpBrowser>,
    ) -> Self {
        let kind = match side {
            Side::Left => PaneKind::Peer,
            Side::Right => PaneKind::Session,
        };
        let pane = cx.new(|cx| FilePane::new(kind, "/".to_string(), cx));
        let name = connection.display_name().to_string().into();
        let host = uuid::Uuid::parse_str(&connection.id).ok();
        pane.update(cx, |pane, cx| {
            pane.folder_owner = host.map(FolderOwner::Host);
            pane.set_source_label(name, cx);
        });
        let (subscription, poll_tasks) =
            listen_to_side(side, &pane, &primary, prefetch.as_ref(), cx);

        pane.update(cx, |pane, cx| pane.set_loading(cx));
        primary.list_dir(start_dir.clone());

        let mut remote = Self {
            connection,
            pane,
            primary,
            prefetch,
            dir_cache: HashMap::new(),
            in_flight: HashSet::from([PathBuf::from(&start_dir)]),
            pending_navigation: Some(PathBuf::from(&start_dir)),
            visited_paths: VecDeque::with_capacity(MAX_VISITED),
            hovering_path: None,
            pending_hover_task: None,
            running_ops: Rc::default(),
            signed_in: None,
            _poll_tasks: poll_tasks,
            _subscription: subscription,
        };
        remote.prefetch_ancestors(&start_dir);
        remote
    }

    /// The folders to re-list in the background, with the channel to ask on.
    fn visited_refresh(&self) -> Option<(SftpHandle, Vec<String>)> {
        let prefetch = self.prefetch.as_ref()?;
        if self.visited_paths.is_empty() {
            return None;
        }
        let paths: Vec<String> = self
            .visited_paths
            .iter()
            .take(REFRESH_RECENT)
            .filter_map(|p| p.to_str().map(String::from))
            .collect();
        tracing::debug!(
            target: "flint::refresh",
            "refreshing {} visited paths",
            paths.len()
        );
        Some((prefetch.clone(), paths))
    }

    fn mark_visited(&mut self, path: &str) {
        let key = PathBuf::from(path);
        if let Some(pos) = self.visited_paths.iter().position(|p| p == &key) {
            self.visited_paths.remove(pos);
        }
        self.visited_paths.push_front(key);
        while self.visited_paths.len() > MAX_VISITED {
            self.visited_paths.pop_back();
        }
    }

    fn mark_in_flight(&mut self, path: &str) {
        self.in_flight.insert(PathBuf::from(path));
    }

    fn clear_in_flight(&mut self, path: &str) {
        self.in_flight.remove(&PathBuf::from(path));
    }

    fn is_in_flight(&self, path: &str) -> bool {
        self.in_flight.contains(&PathBuf::from(path))
    }

    fn cache_get(&self, path: &str) -> Option<&Vec<FileEntry>> {
        self.dir_cache.get(&PathBuf::from(path))
    }

    fn cache_insert(&mut self, path: &str, entries: Vec<FileEntry>) {
        self.dir_cache.insert(PathBuf::from(path), entries);
        prune_dir_cache(&mut self.dir_cache, &self.visited_paths);
    }

    /// Re-list the pane's current folder (used after file operations).
    fn refresh_dir(&mut self, cx: &App) {
        let dir = self.pane.read(cx).path.clone();
        self.mark_in_flight(&dir);
        self.pending_navigation = Some(PathBuf::from(&dir));
        self.primary.list_dir(dir);
    }

    /// List the pane's folder again in the background. Unlike `refresh_dir`
    /// it leaves a navigation the user is waiting on alone.
    fn list_again(&mut self, cx: &App) {
        let dir = self.pane.read(cx).path.clone();
        self.mark_in_flight(&dir);
        self.primary.list_dir(dir);
    }

    /// Put a fresh listing on screen: finish the navigation waiting on `path`,
    /// or update the folder the pane already shows. A listing for any other
    /// folder only goes to the cache, so a late reply never moves the pane.
    fn show_listing(&mut self, path: &str, entries: &[FileEntry], cx: &mut App) {
        if self.pending_navigation.as_deref() == Some(std::path::Path::new(path)) {
            self.pending_navigation = None;
            let entries = entries.to_vec();
            let path = path.to_string();
            self.pane.update(cx, |pane, cx| {
                pane.set_entries(path, entries, cx);
            });
            return;
        }
        if is_same_dir(&self.pane.read(cx).path, path) {
            let entries = entries.to_vec();
            self.pane
                .update(cx, |pane, cx| pane.refresh_entries(entries, cx));
        }
    }

    /// List the folders above `path` ahead, nearest first, so going up shows
    /// them at once. A session often starts deep, where nothing above is known.
    fn prefetch_ancestors(&mut self, path: &str) {
        let Some(prefetch) = self.prefetch.clone() else {
            return;
        };
        let ancestors: Vec<String> = ancestors_to_prefetch(path)
            .into_iter()
            .filter(|ancestor| !self.is_in_flight(ancestor) && self.cache_get(ancestor).is_none())
            .map(String::from)
            .collect();
        if ancestors.is_empty() {
            return;
        }
        for ancestor in &ancestors {
            self.mark_in_flight(ancestor);
        }
        prefetch.prefetch_dirs(ancestors);
    }

    fn trigger_prefetch_for(&mut self, parent: &str, entries: &[FileEntry]) {
        let Some(prefetch) = self.prefetch.clone() else {
            return;
        };
        let to_prefetch: Vec<String> = entries
            .iter()
            .filter(|e| e.opens_as_folder())
            .take(20)
            .map(|e| format!("{}/{}", parent.trim_end_matches('/'), e.name))
            .filter(|p| !self.is_in_flight(p) && self.cache_get(p).is_none())
            .collect();
        if to_prefetch.is_empty() {
            return;
        }
        for path in &to_prefetch {
            self.mark_in_flight(path);
        }
        prefetch.prefetch_dirs(to_prefetch);
    }
}

/// Make the browser of `cx` hear a server's pane and its SFTP channels.
/// Dropping what this returns stops it.
fn listen_to_side(
    side: Side,
    pane: &Entity<FilePane>,
    primary: &SftpHandle,
    prefetch: Option<&SftpHandle>,
    cx: &mut Context<SftpBrowser>,
) -> (Subscription, Vec<Task<()>>) {
    let subscription = cx.subscribe(pane, move |this, _pane, event, cx| {
        this.on_remote_event(side, event, cx);
    });
    let poll_tasks = std::iter::once(primary)
        .chain(prefetch)
        .map(|sftp| poll_sftp_events(side, sftp, cx))
        .collect();
    (subscription, poll_tasks)
}

/// Forward one SFTP channel's events to the browser, tagged with their side.
fn poll_sftp_events(side: Side, sftp: &SftpHandle, cx: &mut Context<SftpBrowser>) -> Task<()> {
    let events = sftp.subscribe();
    cx.spawn(async move |this, cx| loop {
        let Ok(event) = events.recv().await else {
            this.update(cx, |browser, cx| browser.channel_ended(side, cx))
                .ok();
            break;
        };
        if this
            .update(cx, |browser, cx| browser.handle_sftp_event(side, event, cx))
            .is_err()
        {
            break;
        }
    })
}

impl SftpBrowser {
    pub fn new(
        connection: Connection,
        sftp_primary: SftpHandle,
        sftp_prefetch: Option<SftpHandle>,
        home_dir: String,
        file_associations: SharedFileAssociations,
        restore: Option<RestorePaths>,
        cx: &mut Context<Self>,
    ) -> Self {
        let local_home = dirs::home_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".to_string());

        // Fresh connect: local home / remote home dir. Reconnect: the folders the
        // panes were showing before the drop, so the user lands back where they were.
        let (local_start, remote_start) = match restore {
            Some(r) => (r.local, r.remote),
            None => (local_home, home_dir.clone()),
        };

        let local_pane = cx.new(|cx| FilePane::new(PaneKind::Local, local_start.clone(), cx));

        cx.subscribe(&local_pane, |this, _pane, event, cx| {
            this.on_local_event(event, cx);
        })
        .detach();
        // The session draws this view from a cache, and the layout of the
        // panes comes from the preferences.
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();

        let refresh_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(REFRESH_INTERVAL).await;
            // Nobody sees the panes. The next tick after the window shows
            // again catches up.
            if !crate::shell::is_window_visible() {
                continue;
            }

            let result = this.update(cx, |browser, _cx| {
                [Side::Left, Side::Right]
                    .into_iter()
                    .filter_map(|side| browser.side(side)?.visited_refresh())
                    .collect::<Vec<_>>()
            });
            let Ok(batches) = result else { break };
            for (prefetch, paths) in batches {
                prefetch.prefetch_dirs(paths);
            }
        });

        let right = RemoteSide::open(
            Side::Right,
            connection,
            sftp_primary,
            sftp_prefetch,
            remote_start.clone(),
            cx,
        );

        let mut browser = Self {
            _refresh_task: refresh_task,
            progress_shown_at: None,
            focus_handle: cx.focus_handle(),
            home_dir,
            local_pane,
            right,
            peer: None,
            peer_password_input: None,
            left_focus_before_change: None,
            transfers: HashMap::new(),
            stopped_transfers: HashMap::new(),
            kept_ids: BTreeSet::new(),
            copied: None,
            is_session_down: false,
            ended_early: HashSet::new(),
            in_flight_downloads: HashSet::new(),
            open_files: HashMap::new(),
            editor: None,
            is_editor_new: false,
            is_root_save_asked: false,
            file_associations,
            local_load_task: None,
            dragout_task: None,
            dragout_staging: None,
            dragout_batch_task: None,
            // Seed with the start folders so the initial listings don't re-announce
            // them; only genuine navigation away emits PathsChanged.
            persisted_local: local_start.clone(),
            persisted_remote: remote_start,
            transfer_conflicts: VecDeque::new(),
            next_conflict_id: 0,
            is_conflict_choice_for_all: false,
        };

        browser.load_local_dir(&local_start, cx);
        browser.show_root_mode(cx);

        browser
    }

    fn is_root(&self) -> bool {
        self.right.signed_in.is_some()
    }

    fn show_root_mode(&self, cx: &mut Context<Self>) {
        let mode = if self.is_root() {
            RootMode::On
        } else if self.is_session_down || self.right.connection.username == "root" {
            RootMode::Unavailable
        } else {
            RootMode::Off
        };
        let pane = &self.right.pane;
        pane.update(cx, |pane, cx| pane.set_root_mode(mode, cx));
        self.refresh_editor_state(cx);
    }

    /// Why the session's pane must keep its user for now, if it must.
    pub(crate) fn user_switch_refusal(&self) -> Option<String> {
        let name = self.right.connection.display_name();
        let uses_right = |transfer: &&LiveTransfer| transfer.uses(Side::Right);
        let running = self.transfers.values().filter(uses_right).count();
        if running > 0 {
            return Some(busy_message(running, name));
        }
        if self.paused_transfers().any(|t| t.uses(Side::Right)) {
            return Some(trf!(
                "A transfer with {name} is paused. Resume or cancel it in the tasks list first.",
                name = name
            ));
        }
        if self.right.running_ops.get() > 0 {
            return Some(trf!(
                "A file operation on {name} is still running.",
                name = name
            ));
        }
        if !self.in_flight_downloads.is_empty() {
            return Some(tr("A file is still being opened.").to_string());
        }
        let mut conflicts = self.transfer_conflicts.iter();
        if conflicts.any(|conflict| conflict.involves(Side::Right)) {
            return Some(trf!(
                "Answer the question about the transfer with {name} first.",
                name = name
            ));
        }
        // Those that failed do not count: they wait for root, or cannot be saved at all.
        self.edits_to_send(false).next().map(|name| {
            trf!(
                "{name} is not on the host yet. Save it there first.",
                name = name
            )
        })
    }

    /// The names of edits this user can send and has not, those whose last upload failed or
    /// the others.
    fn edits_to_send(&self, has_failed: bool) -> impl Iterator<Item = String> + '_ {
        let edits = self.open_files.iter().filter(move |(local, file)| {
            matches!(file.sync_state, SyncState::Error(_)) == has_failed
                && !needs_root(file.is_root, self.is_root())
                && is_unsent(
                    &file.sync_state,
                    local_mtime(local),
                    file.last_synced_local_mtime,
                )
        });
        edits.map(|(_, file)| remote_file_name(&file.remote))
    }

    /// Everything in the session's pane goes through `root` from here on.
    pub(crate) fn become_root(&mut self, root: SftpHandle, cx: &mut Context<Self>) {
        if self.is_session_down || self.is_root() {
            return;
        }
        // A transfer may have started while sudo was asked.
        if let Some(reason) = self.user_switch_refusal() {
            cx.emit(BrowserEvent::Error(reason));
            return;
        }
        let (primary, prefetch) = self.use_channels(root, None, cx);
        let ignoring = std::iter::once(&primary)
            .chain(prefetch.as_ref())
            .map(|sftp| {
                let events = sftp.subscribe();
                cx.background_spawn(async move { while events.recv().await.is_ok() {} })
            })
            .collect();
        self.right.signed_in = Some(SignedInChannels {
            primary,
            prefetch,
            _ignoring: ignoring,
        });
        self.show_root_mode(cx);
        cx.emit(BrowserEvent::StatusChanged(
            tr("Files are open as root").to_string(),
        ));
        self.send_edits_that_waited_for_root(cx);
    }

    fn send_edits_that_waited_for_root(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<PathBuf> = self
            .open_files
            .iter()
            .filter(|(local, file)| {
                let is_asked = self.is_root_save_asked && self.is_in_editor(local, cx);
                (file.is_root || is_asked) && matches!(file.sync_state, SyncState::Error(_))
            })
            .map(|(local, _)| local.clone())
            .collect();
        self.is_root_save_asked = false;
        for local in waiting {
            self.on_file_changed(local, cx);
        }
    }

    /// `is_confirmed`: the user knows that some edits could not be saved.
    pub(crate) fn leave_root(&mut self, is_confirmed: bool, cx: &mut Context<Self>) {
        if !self.is_root() {
            return;
        }
        if let Some(reason) = self.user_switch_refusal() {
            cx.emit(BrowserEvent::Error(reason));
            return;
        }
        let failed: Vec<String> = self.edits_to_send(true).collect();
        if !is_confirmed && !failed.is_empty() {
            cx.emit(BrowserEvent::LeaveRootQuestion { failed });
            return;
        }
        self.use_signed_in_channels(cx);
        cx.emit(BrowserEvent::StatusChanged(
            tr("Files are open as the normal user").to_string(),
        ));
    }

    fn use_signed_in_channels(&mut self, cx: &mut Context<Self>) {
        let Some(signed_in) = self.right.signed_in.take() else {
            return;
        };
        self.use_channels(signed_in.primary, signed_in.prefetch, cx);
        self.show_root_mode(cx);
    }

    /// Give the session's pane other channels and list its folder over them.
    /// Nothing that one user started or saw may go on as the other.
    fn use_channels(
        &mut self,
        primary: SftpHandle,
        prefetch: Option<SftpHandle>,
        cx: &mut Context<Self>,
    ) -> (SftpHandle, Option<SftpHandle>) {
        let stopped = self.stopped_transfers.iter();
        let stopped: Vec<u64> = stopped
            .filter(|(_, transfer)| transfer.uses(Side::Right))
            .map(|(id, _)| *id)
            .collect();
        self.forget_stopped(&stopped, cx);
        if let Some((_, cancel)) = self.dragout_staging.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.dragout_task = None;
        self.dragout_batch_task = None;

        let right = &mut self.right;
        let (subscription, poll_tasks) =
            listen_to_side(Side::Right, &right.pane, &primary, prefetch.as_ref(), cx);
        right._subscription = subscription;
        right._poll_tasks = poll_tasks;
        right.pending_hover_task = None;
        right.dir_cache.clear();
        right.in_flight.clear();
        right.visited_paths.clear();
        let old = (
            std::mem::replace(&mut right.primary, primary),
            std::mem::replace(&mut right.prefetch, prefetch),
        );
        right.refresh_dir(cx);
        old
    }

    /// The channels put aside have no listener, so on root's side it was root's.
    fn channel_ended(&mut self, side: Side, cx: &mut Context<Self>) {
        if side == Side::Right && self.is_root() {
            self.root_ended(cx);
        }
    }

    /// The root session died: say so, and go back to the user who signed in.
    fn root_ended(&mut self, cx: &mut Context<Self>) {
        const REASON: &str = key!("The root session ended.");
        tracing::warn!(target: "flint::sftp", "the root session ended by itself");
        let (ended, running) = std::mem::take(&mut self.transfers)
            .into_iter()
            .partition::<HashMap<_, _>, _>(|(_, transfer)| transfer.uses(Side::Right));
        self.transfers = running;
        for (id, transfer) in ended {
            transfer.cancel.store(true, Ordering::Relaxed);
            // The left server's worker still reports the end of its copy.
            if transfer.to == Endpoint::Server(Side::Left) {
                self.ended_early.insert(id);
            }
            transfer.checkpoint.remove_local_part();
            cx.emit(BrowserEvent::TransferFinished {
                id,
                outcome: TransferOutcome::Failed(REASON.to_string()),
            });
        }
        self.transfer_conflicts
            .retain(|conflict| !conflict.involves(Side::Right));
        self.use_signed_in_channels(cx);
        // With the whole connection gone, the session says that itself.
        if !self.right.primary.is_closed() {
            cx.emit(BrowserEvent::Error(
                tr("The root session ended. Files are open as the normal user again.").to_string(),
            ));
        }
    }

    fn side(&self, side: Side) -> Option<&RemoteSide> {
        match side {
            Side::Right => Some(&self.right),
            Side::Left => match &self.peer.as_ref()?.state {
                PeerSlotState::Ready(remote) => Some(remote),
                PeerSlotState::Connecting | PeerSlotState::Failed { .. } => None,
            },
        }
    }

    fn side_mut(&mut self, side: Side) -> Option<&mut RemoteSide> {
        match side {
            Side::Right => Some(&mut self.right),
            Side::Left => match &mut self.peer.as_mut()?.state {
                PeerSlotState::Ready(remote) => Some(remote),
                PeerSlotState::Connecting | PeerSlotState::Failed { .. } => None,
            },
        }
    }

    /// The file pane in the left half. `None` while the left server is not
    /// ready and a placeholder is shown instead.
    fn left_pane(&self) -> Option<&Entity<FilePane>> {
        if self.peer.is_none() {
            return Some(&self.local_pane);
        }
        self.side(Side::Left).map(|remote| &remote.pane)
    }

    /// Show the left half if it is hidden. The choice is saved, like the
    /// header's switch.
    fn reveal_second_pane(&mut self, cx: &mut Context<Self>) {
        if Preferences::is_second_pane_shown(cx) {
            return;
        }
        Preferences::update(cx, |prefs| prefs.is_second_pane_shown = true);
        cx.notify();
    }

    /// The other server in the left half, if one was chosen instead of this
    /// computer. Named on the switch that shows the half.
    pub fn left_source_name(&self) -> Option<String> {
        let slot = self.peer.as_ref()?;
        Some(slot.connection.display_name().to_string())
    }

    pub fn list_session_pane_again(&mut self, cx: &mut Context<Self>) {
        self.right.list_again(cx);
    }

    /// The handle that holds the keys when they are in the left half.
    fn left_focus_handle(&self, cx: &App) -> FocusHandle {
        match self.left_pane() {
            Some(pane) => pane.focus_handle(cx),
            None => self.focus_handle.clone(),
        }
    }

    /// The left pane is waiting for `connection` to come up.
    pub fn show_peer_connecting(&mut self, connection: Connection, cx: &mut Context<Self>) {
        self.set_left(
            Some(PeerSlot {
                connection,
                state: PeerSlotState::Connecting,
            }),
            cx,
        );
    }

    /// The left server could not be reached, or its connection dropped.
    pub fn show_peer_failed(
        &mut self,
        connection: Connection,
        was_connected: bool,
        message: String,
        is_password_rejected: bool,
        cx: &mut Context<Self>,
    ) {
        let state = PeerSlotState::Failed {
            was_connected,
            message,
            is_password_rejected,
        };
        self.set_left(Some(PeerSlot { connection, state }), cx);
    }

    /// The left server is connected: show its files in the left pane.
    pub fn attach_peer(
        &mut self,
        connection: Connection,
        primary: SftpHandle,
        prefetch: Option<SftpHandle>,
        start_dir: String,
        cx: &mut Context<Self>,
    ) {
        let remote = RemoteSide::open(
            Side::Left,
            connection.clone(),
            primary,
            prefetch,
            start_dir,
            cx,
        );
        let (verb, target) =
            transfer_wording(PaneKind::Peer, Some(self.right.connection.display_name()));
        remote.pane.update(cx, |pane, cx| {
            pane.set_transfer_label(verb.into(), target.map(Into::into), cx);
        });
        self.set_left(
            Some(PeerSlot {
                connection,
                state: PeerSlotState::Ready(remote),
            }),
            cx,
        );
    }

    /// Put this computer back in the left pane, as it was left.
    pub fn show_local(&mut self, cx: &mut Context<Self>) {
        self.set_left(None, cx);
    }

    /// Give up the left server so the browser that replaces this one can go
    /// on with it. `None` unless its files are showing. This browser must not
    /// be used afterwards: the transfers that go along are no longer its own.
    pub fn take_left_server(&mut self) -> Option<LeftServerCarry> {
        let remote = match self.peer.take() {
            Some(PeerSlot {
                state: PeerSlotState::Ready(remote),
                ..
            }) => remote,
            other => {
                self.peer = other;
                return None;
            }
        };
        // What ran over the session's connection was dropped when it ended.
        let transfers = std::mem::take(&mut self.transfers);
        let ended_early = std::mem::take(&mut self.ended_early);
        tracing::debug!(
            target: "flint::sftp",
            server = remote.connection.display_name(),
            transfers = transfers.len(),
            "left server moves to the new browser",
        );
        Some(LeftServerCarry {
            remote,
            transfers,
            ended_early,
        })
    }

    /// Show a left server that came from the browser this one replaces.
    pub fn adopt_left_server(&mut self, carry: LeftServerCarry, cx: &mut Context<Self>) {
        let LeftServerCarry {
            mut remote,
            transfers,
            ended_early,
        } = carry;
        // The old browser was the one listening. Events that arrived in
        // between wait in the channels.
        let (subscription, poll_tasks) = listen_to_side(
            Side::Left,
            &remote.pane,
            &remote.primary,
            remote.prefetch.as_ref(),
            cx,
        );
        remote._subscription = subscription;
        remote._poll_tasks = poll_tasks;
        remote.pending_hover_task = None;
        self.transfers.extend(transfers);
        self.ended_early.extend(ended_early);
        let connection = remote.connection.clone();
        self.set_left(
            Some(PeerSlot {
                connection,
                state: PeerSlotState::Ready(remote),
            }),
            cx,
        );
    }

    /// The transfers that read from or write to the left server.
    pub fn left_transfers(&self) -> usize {
        self.transfers
            .values()
            .filter(|transfer| transfer.uses(Side::Left))
            .count()
    }

    /// Why the left pane must keep its server for now, if it must.
    pub fn left_busy_reason(&self) -> Option<String> {
        let name = self.peer.as_ref()?.connection.display_name();
        let running = self.left_transfers();
        if running > 0 {
            return Some(busy_message(running, name));
        }
        // Closing the connection would cut a delete of a folder tree halfway.
        if self
            .side(Side::Left)
            .is_some_and(|remote| remote.running_ops.get() > 0)
        {
            return Some(trf!(
                "A file operation on {name} is still running.",
                name = name
            ));
        }
        let is_asking = self
            .transfer_conflicts
            .iter()
            .any(|conflict| conflict.involves(Side::Left));
        is_asking.then(|| {
            trf!(
                "Answer the question about the transfer with {name} first.",
                name = name
            )
        })
    }

    /// The one place the left pane changes what it shows. A server that leaves
    /// takes its transfers with it: its worker is gone and will not report them.
    fn set_left(&mut self, slot: Option<PeerSlot>, cx: &mut Context<Self>) {
        // Several changes can land before one render; the first one knows
        // where the keys were.
        if self.left_focus_before_change.is_none() {
            let old_input = self.peer_password_input.take();
            self.left_focus_before_change = Some((self.left_focus_handle(cx), old_input));
        }
        self.peer_password_input = None;
        let old = std::mem::replace(&mut self.peer, slot);
        if let Some(PeerSlot {
            connection,
            state: PeerSlotState::Ready(_),
        }) = old
        {
            let is_lost = matches!(
                &self.peer,
                Some(PeerSlot {
                    state: PeerSlotState::Failed {
                        was_connected: true,
                        ..
                    },
                    ..
                })
            );
            let reason = left_server_gone_reason(is_lost, connection.display_name());
            self.fail_peer_transfers(&reason, cx);
        }
        let other_server = self
            .peer
            .as_ref()
            .map(|slot| slot.connection.display_name());
        let (verb, target) = transfer_wording(PaneKind::Session, other_server);
        self.right.pane.update(cx, |pane, cx| {
            pane.set_transfer_label(verb.into(), target.map(Into::into), cx);
        });
        cx.notify();
    }

    fn fail_peer_transfers(&mut self, reason: &str, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self
            .transfers
            .iter()
            .filter(|(_, transfer)| transfer.uses(Side::Left))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let Some(transfer) = self.transfers.remove(&id) else {
                continue;
            };
            transfer.cancel.store(true, Ordering::Relaxed);
            tracing::warn!(target: "flint::sftp", id, reason, "transfer lost its server");
            // The right server's worker still has to stop the copy.
            if transfer.to == Endpoint::Server(Side::Right) {
                self.ended_early.insert(id);
            }
            self.keep_stopped(id, transfer, false);
            cx.emit(BrowserEvent::TransferFinished {
                id,
                outcome: TransferOutcome::Failed(reason.to_string()),
            });
        }
    }

    /// What the pane across from `endpoint` shows. `None` across from the
    /// session's server while the left server is not connected.
    fn opposite(&self, endpoint: Endpoint) -> Option<Endpoint> {
        match endpoint {
            Endpoint::Local | Endpoint::Server(Side::Left) => Some(Endpoint::Server(Side::Right)),
            Endpoint::Server(Side::Right) if self.peer.is_none() => Some(Endpoint::Local),
            Endpoint::Server(Side::Right) => {
                self.side(Side::Left).map(|_| Endpoint::Server(Side::Left))
            }
        }
    }

    fn endpoint_pane(&self, endpoint: Endpoint) -> Option<&Entity<FilePane>> {
        match endpoint {
            Endpoint::Local => Some(&self.local_pane),
            Endpoint::Server(side) => self.side(side).map(|remote| &remote.pane),
        }
    }

    /// How a place is named to the user: "this computer" or the server's name.
    fn endpoint_label(&self, endpoint: Endpoint) -> String {
        let server = match endpoint {
            Endpoint::Local => None,
            Endpoint::Server(side) => self.side(side),
        };
        match server {
            Some(remote) => remote.connection.display_name().to_string(),
            None => tr("this computer").to_string(),
        }
    }

    /// The folders the panes are currently showing, captured so an automatic
    /// reconnect can restore them (see [`RestorePaths`]).
    pub fn current_paths(&self, cx: &App) -> RestorePaths {
        RestorePaths {
            local: self.local_pane.read(cx).path.clone(),
            remote: self.right.pane.read(cx).path.clone(),
        }
    }

    /// Announce the current pane folders for persistence, unless nothing changed
    /// since the last announcement. Called whenever a pane reports it navigated.
    fn persist_paths(&mut self, cx: &mut Context<Self>) {
        let local = self.local_pane.read(cx).path.clone();
        let remote = self.right.pane.read(cx).path.clone();
        if local == self.persisted_local && remote == self.persisted_remote {
            return;
        }
        self.persisted_local = local.clone();
        self.persisted_remote = remote.clone();
        cx.emit(BrowserEvent::PathsChanged { local, remote });
    }

    /// The session's own connection ended. The session marks the tasks that
    /// ran over it as failed itself, so they are forgotten here and a late
    /// report from a worker changes nothing. A transfer that only uses the
    /// left server goes on.
    pub fn session_ended(&mut self, cx: &mut Context<Self>) {
        self.is_session_down = true;
        // The right server's workers are gone. A copy that wrote to the left
        // server is still being stopped by that one's worker.
        self.ended_early = self
            .transfers
            .iter()
            .filter(|(_, transfer)| transfer.from == Endpoint::Server(Side::Right))
            .filter(|(_, transfer)| transfer.to == Endpoint::Server(Side::Left))
            .map(|(id, _)| *id)
            .collect();
        let (ended, running) = std::mem::take(&mut self.transfers)
            .into_iter()
            .partition::<HashMap<_, _>, _>(|(_, transfer)| transfer.uses(Side::Right));
        self.transfers = running;
        for (id, transfer) in ended {
            self.keep_stopped(id, transfer, false);
        }
        // The answers would start transfers on a dead connection.
        self.transfer_conflicts.clear();
        self.show_root_mode(cx);
    }

    fn handle_sftp_event(&mut self, side: Side, event: SftpEvent, cx: &mut Context<Self>) {
        match event {
            SftpEvent::PrefetchComplete { path, entries } => {
                let Some(remote) = self.side_mut(side) else {
                    return;
                };
                remote.clear_in_flight(&path);
                remote.show_listing(&path, &entries, cx);
                remote.cache_insert(&path, entries);
                return;
            }

            SftpEvent::DirListed { path, entries } => {
                let Some(remote) = self.side_mut(side) else {
                    return;
                };
                remote.clear_in_flight(&path);
                // Visited first, so a full cache keeps this folder.
                remote.mark_visited(&path);
                remote.cache_insert(&path, entries.clone());
                remote.show_listing(&path, &entries, cx);
                remote.trigger_prefetch_for(&path, &entries);
                if side == Side::Right {
                    self.prefetch_dragout(&path, &entries, cx);
                }
            }

            SftpEvent::DownloadComplete { local } => {
                tracing::info!(?local, "download complete");
                let dir = local
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "/".to_string());
                // Reloading another folder would pull the pane back into it.
                if is_same_dir(&self.local_pane.read(cx).path, &dir) {
                    self.reload_local_dir(cx);
                }
            }

            SftpEvent::UploadComplete { remote } => {
                tracing::info!(remote, "upload complete");
                let dir = PathBuf::from(&remote)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "/".to_string());
                // Only re-list a folder the user is in or on the way to. The
                // listing then updates the pane in place; any other folder is
                // dropped from the cache so the next visit fetches it fresh.
                let Some(target) = self.side_mut(side) else {
                    return;
                };
                let key = PathBuf::from(&dir);
                let is_wanted = target.pending_navigation.as_ref() == Some(&key)
                    || is_same_dir(&target.pane.read(cx).path, &dir);
                if is_wanted {
                    target.mark_in_flight(&dir);
                    target.primary.list_dir(dir);
                } else {
                    target.dir_cache.remove(&key);
                }
            }

            SftpEvent::TransferProgress {
                id,
                name,
                done,
                total,
            } => {
                // Throttled by the worker (~10/s). Tracked transfers also feed
                // the tasks popover; everything updates the status bar.
                if let Some(id) = id {
                    cx.emit(BrowserEvent::TransferProgress { id, done, total });
                }
                let is_recent = self
                    .progress_shown_at
                    .is_some_and(|at| at.elapsed() < STATUS_PROGRESS_INTERVAL);
                if is_recent && done < total {
                    return;
                }
                self.progress_shown_at = Some(std::time::Instant::now());
                let text = if total > 0 {
                    let pct = ((done as f64 / total as f64) * 100.0).min(100.0) as u32;
                    format!(
                        "{name}: {pct}% ({} / {})",
                        crate::ui::file_pane::fmt_size(done),
                        crate::ui::file_pane::fmt_size(total),
                    )
                } else {
                    format!("{name}: {}", crate::ui::file_pane::fmt_size(done))
                };
                cx.emit(BrowserEvent::Progress {
                    text,
                    is_task: id.is_some(),
                });
                return;
            }

            SftpEvent::TransferWaiting { id, is_waiting } => {
                cx.emit(BrowserEvent::TransferWaiting { id, is_waiting });
                return;
            }

            SftpEvent::TransferFinished { id, name, outcome } => {
                // The task is already closed, or it was never ours.
                let Some(mut transfer) = self.transfers.remove(&id) else {
                    tracing::debug!(id, name, "the end of a transfer that is no longer tracked");
                    if self.ended_early.remove(&id) {
                        if let Some(remote) = self.side_mut(side) {
                            remote.list_again(cx);
                        }
                    }
                    return;
                };
                match &outcome {
                    TransferOutcome::Done { .. } => {
                        // The pane reloads on Download/UploadComplete.
                        let status = transfer.kind.done_status();
                        cx.emit(BrowserEvent::StatusChanged(status.to_string()));
                    }
                    // The worker knows no pause: it stopped as for a cancel, but kept the part.
                    TransferOutcome::Canceled if transfer.is_pausing() => {
                        self.reload_after_stopped_transfer(side, &transfer, cx);
                        self.keep_stopped(id, transfer, true);
                        self.update_kept(true, cx);
                        cx.emit(BrowserEvent::StatusChanged(trf!(
                            "Paused: {name}",
                            name = name
                        )));
                        cx.emit(BrowserEvent::TransferPaused { id });
                        cx.notify();
                        return;
                    }
                    // What stopped halfway changed its target: a partial file
                    // is removed, a partial folder tree stays. Show the real
                    // state.
                    TransferOutcome::Canceled | TransferOutcome::Failed(_) => {
                        if let TransferOutcome::Canceled = outcome {
                            self.start_over(&mut transfer);
                            cx.emit(BrowserEvent::StatusChanged(trf!(
                                "Canceled: {name}",
                                name = name
                            )));
                        }
                        self.reload_after_stopped_transfer(side, &transfer, cx);
                        self.keep_stopped(id, transfer, false);
                    }
                }
                self.update_kept(false, cx);
                cx.emit(BrowserEvent::TransferFinished { id, outcome });
            }

            SftpEvent::ListFailed {
                path,
                error,
                is_background,
            } => {
                self.handle_list_failed(side, path, error, is_background, cx);
            }

            SftpEvent::Error(msg) => {
                tracing::warn!(msg, "sftp error");
                cx.emit(BrowserEvent::Error(msg));
            }

            SftpEvent::Disconnected => {
                tracing::info!("sftp disconnected");
            }
        }
        cx.notify();
    }

    /// `side` is the server whose worker reported the end, which is the one
    /// that was written to unless the transfer was a download.
    fn reload_after_stopped_transfer(
        &mut self,
        side: Side,
        transfer: &LiveTransfer,
        cx: &mut Context<Self>,
    ) {
        if transfer.kind != TransferKind::Download {
            if let Some(remote) = self.side_mut(side) {
                remote.list_again(cx);
            }
            return;
        }
        self.reload_local_dir(cx);
    }

    fn on_local_event(&mut self, event: &FilePaneEvent, cx: &mut Context<Self>) {
        match event {
            FilePaneEvent::NavigateTo(path) => {
                self.load_local_dir(path, cx);
            }
            FilePaneEvent::PathChanged => {
                self.persist_paths(cx);
            }
            FilePaneEvent::FileSelected { .. } => {
                cx.notify();
            }
            FilePaneEvent::EntryDropped(entry) => {
                self.transfer_dropped(Endpoint::Local, entry, cx);
            }
            // Local entries are already real paths, so there is nothing to stage.
            FilePaneEvent::DragStarted(_) | FilePaneEvent::ExternalDragUnavailable { .. } => {}
            FilePaneEvent::ExternalDropped(_) => {}
            FilePaneEvent::HoverEntry(_) => {}
            FilePaneEvent::OpenFile(_) => {}
            FilePaneEvent::RequestOpenWith(_) => {}
            FilePaneEvent::PreviewRequested {
                path,
                limit,
                is_after_move,
            } => {
                let (path, limit) = (path.clone(), *limit);
                let executor = cx.background_executor().clone();
                let read = async move { executor.spawn(read_local_head(path, limit)).await };
                load_preview(&self.local_pane.clone(), *is_after_move, read, cx);
            }
            FilePaneEvent::TransferRequested { paths } => {
                // Local pane: upload into the remote pane's current folder.
                let sources = paths
                    .iter()
                    .map(|path| Source::Local(PathBuf::from(path)))
                    .collect();
                self.request_transfers(sources, Endpoint::Server(Side::Right), cx);
            }
            // Creating and renaming take milliseconds on a local disk, so they
            // run on the GPUI thread (as the cache-dir creation in
            // open_remote_file does).
            FilePaneEvent::CreateDir { path } => {
                self.local_fs_op(std::fs::create_dir(path), tr("Folder created"), cx);
            }
            FilePaneEvent::CreateFile { path } => {
                let result = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .map(drop);
                self.local_fs_op(result, tr("File created"), cx);
            }
            FilePaneEvent::Duplicate { from, to } => {
                let item = EntryRef {
                    path: from.clone(),
                    is_dir: false,
                };
                self.copy_within(Endpoint::Local, vec![(item, to.clone())], cx);
            }
            FilePaneEvent::CopyRequested { items } => {
                self.copy_entries(self.local_pane.entity_id(), items, cx);
            }
            FilePaneEvent::PasteRequested => self.paste(Endpoint::Local, cx),
            FilePaneEvent::Rename { from, to } => {
                self.local_fs_op(std::fs::rename(from, to), tr("Renamed"), cx);
            }
            FilePaneEvent::MoveInto { items, dir } => {
                let (items, dir) = (items.clone(), dir.clone());
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { move_local_items(&items, &dir) })
                        .await;
                    this.update(cx, |browser, cx| {
                        let result = result.map_err(std::io::Error::other);
                        browser.local_fs_op(result, tr("Moved"), cx);
                    })
                    .ok();
                })
                .detach();
            }
            FilePaneEvent::Delete { items } => {
                self.delete_local(items.clone(), cx);
            }
            FilePaneEvent::SourcePickerRequested => {
                cx.emit(BrowserEvent::LeftSourcePickerRequested);
            }
            // Remote-only items: the local menu never offers them.
            FilePaneEvent::Chmod { .. }
            | FilePaneEvent::TerminalFolderRequested
            | FilePaneEvent::OpenAsRootRequested
            | FilePaneEvent::LeaveRootRequested
            | FilePaneEvent::CdTerminalHere(_)
            | FilePaneEvent::EditInFlint(_)
            | FilePaneEvent::EditInTerminal(_) => {}
        }
    }

    /// Trash local entries off the GPUI thread: a selection of big folders
    /// takes long enough to freeze the window.
    fn delete_local(&mut self, items: Vec<EntryRef>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { delete_local_items(&items, move_to_trash) })
                .await;
            this.update(cx, |browser, cx| {
                let result = result.map_err(std::io::Error::other);
                browser.local_fs_op(result, tr(MOVED_TO_TRASH), cx);
            })
            .ok();
        })
        .detach();
    }

    /// Finish a local-pane file operation: report the outcome and reload the
    /// listing (also clears the pane's loading spinner on error).
    fn local_fs_op(
        &mut self,
        result: std::io::Result<()>,
        ok_status: &str,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => cx.emit(BrowserEvent::StatusChanged(ok_status.to_string())),
            Err(e) => cx.emit(BrowserEvent::Error(e.to_string())),
        }
        // A full load, not `reload_local_dir`: the pane shows its spinner
        // since the user confirmed the operation, and only this clears it.
        let dir = self.local_pane.read(cx).path.clone();
        self.load_local_dir(&dir, cx);
    }

    fn on_remote_event(&mut self, side: Side, event: &FilePaneEvent, cx: &mut Context<Self>) {
        let is_session = side == Side::Right;
        match event {
            FilePaneEvent::NavigateTo(path) => {
                let Some(remote) = self.side_mut(side) else {
                    return;
                };
                remote.prefetch_ancestors(path);
                let cached = remote.cache_get(path).cloned();
                if let Some(entries) = cached {
                    remote.pending_navigation = None;
                    let path = path.clone();
                    remote.pane.update(cx, |pane, cx| {
                        pane.set_entries(path.clone(), entries, cx);
                    });
                    if !remote.is_in_flight(&path) {
                        remote.mark_in_flight(&path);
                        remote.primary.list_dir(path);
                    }
                    return;
                }
                remote.pending_navigation = Some(PathBuf::from(path));
                if !remote.is_in_flight(path) {
                    remote.mark_in_flight(path);
                    remote.primary.list_dir(path.clone());
                }
            }
            FilePaneEvent::PathChanged => {
                self.persist_paths(cx);
            }
            FilePaneEvent::FileSelected { path } => {
                // Picking a file out of the list is as good a sign that it is
                // about to be dragged as hovering it.
                if is_session {
                    self.warm_dragout(path.clone(), cx);
                }
                cx.notify();
            }
            FilePaneEvent::EntryDropped(entry) => {
                self.transfer_dropped(Endpoint::Server(side), entry, cx);
            }
            FilePaneEvent::DragStarted(entry) if is_session => {
                // Only a single file can leave the window (see the pane's
                // external drag payload), so only that is worth staging.
                if let [item] = &*entry.items {
                    self.warm_dragout(item.path.clone(), cx);
                }
            }
            FilePaneEvent::ExternalDragUnavailable { name, reason } => {
                cx.emit(match reason {
                    Some(reason) => BrowserEvent::Error(trf!(
                        "Can't drag out {name}: {reason}",
                        name = name,
                        reason = reason
                    )),
                    None => BrowserEvent::StatusChanged(trf!(
                        "Still copying {name}. Drag it again in a moment.",
                        name = name
                    )),
                });
            }
            FilePaneEvent::ExternalDropped(paths) => {
                self.upload_paths(side, paths, cx);
            }
            FilePaneEvent::OpenFile(path) if is_session => {
                self.open_remote_file(path.clone(), OpenWith::UsualApp, cx);
            }
            FilePaneEvent::RequestOpenWith(path) if is_session => {
                self.open_remote_file(path.clone(), OpenWith::PickedApp, cx);
            }
            FilePaneEvent::EditInFlint(path) if is_session => {
                self.edit_remote_file(path.clone(), cx);
            }
            FilePaneEvent::CdTerminalHere(path) if is_session => {
                cx.emit(BrowserEvent::CdTerminalHere(path.clone()));
            }
            FilePaneEvent::TerminalFolderRequested if is_session => {
                cx.emit(BrowserEvent::TerminalFolderRequested);
            }
            FilePaneEvent::OpenAsRootRequested if is_session => {
                cx.emit(BrowserEvent::OpenAsRootRequested);
            }
            FilePaneEvent::LeaveRootRequested if is_session => self.leave_root(false, cx),
            // The terminal belongs to the user who signed in.
            FilePaneEvent::EditInTerminal(path) if is_session && self.is_root() => {
                self.open_remote_file(path.clone(), OpenWith::UsualApp, cx);
            }
            FilePaneEvent::EditInTerminal(path) if is_session => {
                cx.emit(BrowserEvent::EditInTerminal(path.clone()));
            }
            FilePaneEvent::PreviewRequested {
                path,
                limit,
                is_after_move,
            } => {
                let Some(remote) = self.side(side) else {
                    return;
                };
                let sftp = remote.primary.clone();
                let (path, limit) = (path.clone(), *limit);
                let read = async move { sftp.read_head(path, limit).await };
                load_preview(&remote.pane.clone(), *is_after_move, read, cx);
            }
            FilePaneEvent::HoverEntry(maybe_path) => {
                let Some(remote) = self.side_mut(side) else {
                    return;
                };
                let maybe_path = maybe_path.clone();
                remote.hovering_path = maybe_path.clone();
                remote.pending_hover_task = None;

                let Some(path) = maybe_path else { return };

                let is_dir = remote
                    .pane
                    .read(cx)
                    .entry_at(&path)
                    .map(|entry| entry.opens_as_folder())
                    .unwrap_or(false);
                if is_dir && remote.cache_get(&path).is_some() {
                    return;
                }

                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                    this.update(cx, |browser, cx| {
                        browser.hover_settled(side, path, is_dir, cx)
                    })
                    .ok();
                });
                if let Some(remote) = self.side_mut(side) {
                    remote.pending_hover_task = Some(task);
                }
            }
            FilePaneEvent::TransferRequested { paths } => {
                // Into the folder the other pane shows, so that pane must be
                // on screen for the user to see where the files went.
                self.reveal_second_pane(cx);
                let Some(to) = self.opposite(Endpoint::Server(side)) else {
                    cx.emit(BrowserEvent::Error(tr(LEFT_NOT_CONNECTED).to_string()));
                    return;
                };
                let sources = paths
                    .iter()
                    .map(|path| Source::Server(side, path.clone()))
                    .collect();
                self.request_transfers(sources, to, cx);
            }
            FilePaneEvent::SourcePickerRequested if !is_session => {
                cx.emit(BrowserEvent::LeftSourcePickerRequested);
            }
            FilePaneEvent::CreateDir { path } => {
                let Some(sftp) = self.side(side).map(|remote| remote.primary.clone()) else {
                    return;
                };
                let path = path.clone();
                self.remote_fs_op(
                    side,
                    async move { sftp.make_dir(path).await },
                    tr("Folder created"),
                    cx,
                );
            }
            FilePaneEvent::Rename { from, to } => {
                let Some(sftp) = self.side(side).map(|remote| remote.primary.clone()) else {
                    return;
                };
                let (from, to) = (from.clone(), to.clone());
                self.remote_fs_op(
                    side,
                    async move { sftp.rename(from, to).await },
                    tr("Renamed"),
                    cx,
                );
            }
            FilePaneEvent::CreateFile { path } => {
                let Some(sftp) = self.primary(side) else {
                    return;
                };
                let path = path.clone();
                let op = async move {
                    let empty = scratch_file();
                    std::fs::write(&empty, b"")?;
                    let result = sftp.upload_file(empty.clone(), path).await;
                    let _ = std::fs::remove_file(&empty);
                    result
                };
                self.remote_fs_op(side, op, tr("File created"), cx);
            }
            FilePaneEvent::Duplicate { from, to } => {
                let item = EntryRef {
                    path: from.clone(),
                    is_dir: false,
                };
                self.copy_within(Endpoint::Server(side), vec![(item, to.clone())], cx);
            }
            FilePaneEvent::CopyRequested { items } => {
                if let Some(pane) = self.side(side).map(|remote| remote.pane.entity_id()) {
                    self.copy_entries(pane, items, cx);
                }
            }
            FilePaneEvent::PasteRequested => self.paste(Endpoint::Server(side), cx),
            // These run as one operation over the whole list, so the folder
            // is listed again once, not once per entry.
            FilePaneEvent::MoveInto { items, dir } => {
                let Some(sftp) = self.side(side).map(|remote| remote.primary.clone()) else {
                    return;
                };
                let op = move_remote_items(sftp, items.clone(), dir.clone());
                self.remote_fs_op(side, op, tr("Moved"), cx);
            }
            FilePaneEvent::Delete { items } => {
                let Some(sftp) = self.side(side).map(|remote| remote.primary.clone()) else {
                    return;
                };
                let items = items.clone();
                cx.emit(BrowserEvent::StatusChanged(tr("Deleting…").to_string()));
                self.remote_fs_op(side, delete_remote_items(sftp, items), tr("Deleted"), cx);
            }
            FilePaneEvent::Chmod { paths, mode } => {
                let Some(sftp) = self.side(side).map(|remote| remote.primary.clone()) else {
                    return;
                };
                let (paths, mode) = (paths.clone(), *mode);
                self.remote_fs_op(
                    side,
                    async move {
                        let total = paths.len();
                        let mut errors = Vec::new();
                        for path in paths {
                            if let Err(e) = sftp.set_permissions(path.clone(), mode).await {
                                tracing::warn!(path, ?e, "chmod failed");
                                errors.push(e.to_string());
                            }
                        }
                        batch_result(BatchAction::SetMode, total, errors)
                            .map_err(anyhow::Error::msg)
                    },
                    tr("Permissions updated"),
                    cx,
                );
            }
            // Only the session's own pane opens files, feeds drag-out and
            // talks to the terminal. Its pill opens no picker.
            FilePaneEvent::DragStarted(_)
            | FilePaneEvent::OpenFile(_)
            | FilePaneEvent::RequestOpenWith(_)
            | FilePaneEvent::CdTerminalHere(_)
            | FilePaneEvent::EditInFlint(_)
            | FilePaneEvent::EditInTerminal(_)
            | FilePaneEvent::TerminalFolderRequested
            | FilePaneEvent::OpenAsRootRequested
            | FilePaneEvent::LeaveRootRequested
            | FilePaneEvent::SourcePickerRequested => {}
        }
    }

    /// The pointer stayed on a row: fetch what the user is likely to need next.
    fn hover_settled(&mut self, side: Side, path: String, is_dir: bool, cx: &mut Context<Self>) {
        let Some(remote) = self.side(side) else {
            return;
        };
        if remote.hovering_path.as_deref() != Some(path.as_str()) {
            return;
        }
        if is_dir {
            if let Some(prefetch) = remote.prefetch.as_ref() {
                prefetch.prefetch_dirs(vec![path]);
            }
            return;
        }
        if side != Side::Right {
            return;
        }
        // A hover is a weak sign, so it only fetches small files. The rest
        // stage on click or on the drag itself.
        let is_small = self
            .right
            .pane
            .read(cx)
            .entry_at(&path)
            .is_some_and(|e| e.size <= DRAGOUT_PREFETCH_MAX_FILE);
        if is_small {
            self.warm_dragout(path, cx);
        }
    }

    /// Run a remote file operation, then report the outcome and re-list that
    /// pane's current folder (which also clears its loading spinner).
    fn remote_fs_op(
        &mut self,
        side: Side,
        op: impl std::future::Future<Output = anyhow::Result<()>> + 'static,
        ok_status: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self.side(side) else {
            return;
        };
        let running_ops = remote.running_ops.clone();
        running_ops.set(running_ops.get() + 1);
        cx.spawn(async move |this, cx| {
            let result = op.await;
            running_ops.set(running_ops.get() - 1);
            this.update(cx, |browser, cx| {
                match result {
                    Ok(()) => cx.emit(BrowserEvent::StatusChanged(ok_status.to_string())),
                    Err(e) => cx.emit(BrowserEvent::Error(e.to_string())),
                }
                // The left pane may show another server by now.
                let remote = browser
                    .side_mut(side)
                    .filter(|remote| Rc::ptr_eq(&remote.running_ops, &running_ops));
                if let Some(remote) = remote {
                    remote.refresh_dir(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn handle_list_failed(
        &mut self,
        side: Side,
        path: String,
        error: String,
        is_background: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self.side_mut(side) else {
            return;
        };
        remote.clear_in_flight(&path);
        // The folder may be gone or unreadable now; do not serve it from cache.
        remote.dir_cache.remove(&PathBuf::from(&path));

        let pane_path = remote.pane.read(cx).path.clone();
        let report = list_failure_report(
            remote.pending_navigation.as_deref(),
            &pane_path,
            &path,
            is_background,
        );
        match report {
            ListFailureReport::InPane => {
                tracing::warn!(path, error, "remote folder could not be listed");
                remote.pending_navigation = None;
                remote
                    .pane
                    .update(cx, |pane, cx| pane.set_list_error(path, error, cx));
            }
            ListFailureReport::StatusLine => {
                tracing::warn!(path, error, "sftp listing failed");
                cx.emit(BrowserEvent::Error(error));
            }
            ListFailureReport::Silent => {}
        }
    }

    /// List a local folder off the GPUI thread: a big folder or a slow
    /// network mount takes long enough to freeze the window.
    fn load_local_dir(&mut self, path: &str, cx: &mut Context<Self>) {
        let path = path.to_owned();
        let pane = self.local_pane.downgrade();
        self.local_load_task = Some(cx.spawn(async move |_this, cx| {
            let dir = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { load_local_entries(&dir) })
                .await;
            pane.update(cx, |pane, cx| match result {
                Ok(entries) => pane.set_entries(path, entries, cx),
                Err(e) => {
                    tracing::warn!(path, ?e, "local folder could not be listed");
                    pane.set_list_error(path, e.to_string(), cx);
                }
            })
            .ok();
        }));
    }

    /// List the folder on screen again after something changed in it. Unlike
    /// [`Self::load_local_dir`] this leaves a navigation the user is waiting
    /// on alone, and a failure keeps the old listing.
    fn reload_local_dir(&mut self, cx: &mut Context<Self>) {
        let path = self.local_pane.read(cx).path.clone();
        let pane = self.local_pane.downgrade();
        cx.spawn(async move |_this, cx| {
            let dir = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { load_local_entries(&dir) })
                .await;
            let Ok(entries) = result else { return };
            pane.update(cx, |pane, cx| {
                if is_same_dir(&pane.path, &path) {
                    pane.refresh_entries(entries, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Allocate a task id + cancel flag for a transfer and announce it, so the
    /// session lists it in the tasks popover with a progress ring and a stop
    /// button.
    #[allow(clippy::too_many_arguments)]
    fn begin_transfer(
        &mut self,
        target_dir: &str,
        name: &str,
        kind: TransferKind,
        (from, source_path): (Endpoint, &str),
        to: Endpoint,
        route: Option<String>,
        checkpoint: TransferCheckpoint,
        cx: &mut Context<Self>,
    ) -> (u64, CancelFlag) {
        let id = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = CancelFlag::default();
        let transfer = LiveTransfer {
            kind,
            from,
            to,
            source_path: source_path.to_string(),
            servers: (self.server_id(from), self.server_id(to)),
            target_dir: target_dir.to_string(),
            name: name.to_string(),
            cancel: cancel.clone(),
            is_resumed: checkpoint.can_resume(),
            checkpoint,
            is_paused: false,
        };
        let uses_session = transfer.uses(Side::Right);
        self.transfers.insert(id, transfer);
        cx.emit(BrowserEvent::TransferStarted {
            id,
            name: name.to_string(),
            kind,
            route,
            uses_session,
            cancel: cancel.clone(),
        });
        (id, cancel)
    }

    /// Transfer everything a drag carries to the pane it was dropped on. Only
    /// a drag from the pane across counts. Each entry is its own transfer, and
    /// each is checked for a name conflict.
    fn transfer_dropped(&mut self, to: Endpoint, entry: &DraggedEntry, cx: &mut Context<Self>) {
        let Some(from) = self.opposite(to) else {
            return;
        };
        if self.endpoint_pane(from).map(Entity::entity_id) != Some(entry.source) {
            return;
        }
        let sources = entry
            .items
            .iter()
            .map(|item| Source::at(from, &item.path))
            .collect();
        self.request_transfers(sources, to, cx);
    }

    /// The folder the pane of `to` shows, and the items its listing has there
    /// by name. The error says why nothing can be sent there. A local folder
    /// is checked on disk item by item instead, so its map stays empty. On a
    /// server a file created since the listing is not noticed.
    fn target_listing(
        &self,
        to: Endpoint,
        cx: &App,
    ) -> Result<(String, HashMap<String, FileFacts>), String> {
        let Endpoint::Server(side) = to else {
            return Ok((self.local_pane.read(cx).path.clone(), HashMap::new()));
        };
        let Some(remote) = self.side(side) else {
            return Err(tr(LEFT_NOT_CONNECTED).to_string());
        };
        let pane = remote.pane.read(cx);
        // Before its first listing the pane has no folder and no names to
        // check: the transfer would land in "/" and replace without asking.
        if !pane.is_listed() {
            return Err(not_listed_message(remote.connection.display_name()));
        }
        let listed = pane
            .entries
            .iter()
            .map(|e| (e.name.clone(), entry_facts(e)))
            .collect();
        Ok((pane.path.clone(), listed))
    }

    fn source_facts(&self, source: &Source, cx: &App) -> FileFacts {
        let facts = match source {
            Source::Local(path) => local_facts(path),
            Source::Server(side, path) => self
                .side(*side)
                .and_then(|remote| remote.pane.read(cx).entry_at(path))
                .map(entry_facts),
        };
        facts.unwrap_or(FileFacts {
            is_folder: false,
            size: 0,
            mtime: 0,
        })
    }

    /// Send each source into the folder the pane of `to` shows, or ask first
    /// when its name is taken there. All sources come from one place.
    /// Whether the stopped transfer `id` can start again: both of its ends
    /// are connected.
    pub(crate) fn can_retry(&self, id: u64) -> bool {
        self.stopped_transfers.get(&id).is_some_and(|transfer| {
            let is_down = self.is_session_down && transfer.uses(Side::Right);
            !is_down && self.is_connected_as_before(transfer)
        })
    }

    /// Whether starting it again goes on from what has arrived.
    pub(crate) fn can_resume(&self, id: u64) -> bool {
        self.can_retry(id)
            && self
                .stopped_transfers
                .get(&id)
                .is_some_and(|transfer| transfer.checkpoint.can_resume())
    }

    fn is_connected_as_before(&self, transfer: &LiveTransfer) -> bool {
        let is_there = |endpoint| match endpoint {
            Endpoint::Local => true,
            Endpoint::Server(side) => self.side(side).is_some(),
        };
        let now = (self.server_id(transfer.from), self.server_id(transfer.to));
        is_there(transfer.from) && is_there(transfer.to) && transfer.servers == now
    }

    /// The saved host behind `endpoint`, `None` for this computer.
    fn server_id(&self, endpoint: Endpoint) -> Option<String> {
        let Endpoint::Server(side) = endpoint else {
            return None;
        };
        self.side(side).map(|remote| remote.connection.id.clone())
    }

    /// Start a stopped transfer again, to the same target name.
    pub(crate) fn retry_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.can_retry(id) {
            return;
        }
        let Some(transfer) = self.stopped_transfers.remove(&id) else {
            return;
        };
        tracing::info!(
            id,
            name = transfer.name,
            "starting a stopped transfer again"
        );
        let source = Source::at(transfer.from, &transfer.source_path);
        self.start_transfer(
            source,
            transfer.to,
            &transfer.target_dir,
            &transfer.name,
            transfer.checkpoint,
            cx,
        );
        self.update_kept(false, cx);
    }

    pub(crate) fn can_pause(&self, id: u64) -> bool {
        self.transfers
            .get(&id)
            .is_some_and(|transfer| transfer.checkpoint.can_pause() && !transfer.is_pausing())
    }

    /// The worker stops at the next chunk; `BrowserEvent::TransferPaused` follows.
    pub(crate) fn pause_transfer(&self, id: u64) {
        if let Some(transfer) = self.transfers.get(&id) {
            transfer.checkpoint.request_pause();
        }
    }

    fn keep_stopped(&mut self, id: u64, mut transfer: LiveTransfer, is_paused: bool) {
        // A worker may still hold the old one, on a connection that only looks dead.
        transfer.checkpoint = transfer.checkpoint.detach();
        transfer.is_paused = is_paused;
        transfer.is_resumed = false;
        self.stopped_transfers.insert(id, transfer);
    }

    /// These will not go on: remove their part files.
    pub(crate) fn forget_stopped(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        for id in ids {
            let Some(transfer) = self.stopped_transfers.remove(id) else {
                continue;
            };
            let had_part = transfer.checkpoint.can_resume();
            self.discard_part(&transfer);
            if had_part {
                self.reload_target(&transfer, cx);
            }
        }
    }

    /// A paused transfer is canceled. Like one canceled while it ran, it can start over.
    pub(crate) fn cancel_paused(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(mut transfer) = self.stopped_transfers.remove(&id) else {
            return;
        };
        self.start_over(&mut transfer);
        self.reload_target(&transfer, cx);
        self.keep_stopped(id, transfer, false);
        self.update_kept(false, cx);
    }

    /// Remove what has arrived and forget it: a retry sends everything again.
    fn start_over(&self, transfer: &mut LiveTransfer) {
        self.discard_part(transfer);
        transfer.checkpoint = TransferCheckpoint::default();
    }

    fn reload_target(&mut self, transfer: &LiveTransfer, cx: &mut Context<Self>) {
        match transfer.to {
            Endpoint::Local => self.reload_local_dir(cx),
            Endpoint::Server(side) => self.reload_after_stopped_transfer(side, transfer, cx),
        }
    }

    /// The part on a server that is not connected stays there.
    fn discard_part(&self, transfer: &LiveTransfer) {
        transfer.checkpoint.remove_local_part();
        let Endpoint::Server(side) = transfer.to else {
            return;
        };
        if !self.is_connected_as_before(transfer) {
            return;
        }
        if let Some(sftp) = self.primary(side) {
            sftp.discard_part(transfer.checkpoint.clone());
        }
    }

    /// The host its transfers can be kept for: a saved one, and nothing done as root.
    fn host_to_keep_for(&self, cx: &App) -> Option<uuid::Uuid> {
        let host = uuid::Uuid::parse_str(&self.right.connection.id).ok()?;
        (!self.is_root() && kept_transfers::is_saved_host(host, cx)).then_some(host)
    }

    /// The running and the paused transfers that a quit does not lose.
    fn transfers_kept_on_quit(&self, cx: &App) -> (Vec<u64>, Vec<u64>) {
        if self.host_to_keep_for(cx).is_none() {
            return Default::default();
        }
        let running = self.transfers.iter();
        let running = running.filter(|(_, t)| t.can_be_kept() && t.checkpoint.can_pause());
        let paused = self.stopped_transfers.iter();
        let paused = paused.filter(|(_, t)| t.can_be_kept() && t.is_paused);
        (
            running.map(|(id, _)| *id).collect(),
            paused.map(|(id, _)| *id).collect(),
        )
    }

    /// How many of the running and the paused transfers a quit does not lose.
    pub(crate) fn kept_on_quit(&self, cx: &App) -> (usize, usize) {
        let (running, paused) = self.transfers_kept_on_quit(cx);
        (running.len(), paused.len())
    }

    /// Bring the file up to date, so a crash does not lose a paused transfer. A resumed one stays
    /// in it until it ends. False when that failed.
    fn update_kept(&mut self, has_new_progress: bool, cx: &mut Context<Self>) -> bool {
        let host = self.host_to_keep_for(cx);
        let transfers = self.transfers.iter().chain(&self.stopped_transfers);
        let kept: HashMap<u64, (uuid::Uuid, &LiveTransfer)> = transfers
            .filter(|(_, transfer)| transfer.is_paused || transfer.is_resumed)
            .filter(|(_, transfer)| transfer.can_be_kept())
            .filter_map(|(id, transfer)| Some((*id, (host?, transfer))))
            .collect();
        let ids: BTreeSet<u64> = kept.keys().copied().collect();
        if ids == self.kept_ids && (!has_new_progress || ids.is_empty()) {
            return true;
        }
        let kept = kept
            .into_iter()
            .map(|(id, (host, transfer))| (id, transfer.for_file(host)))
            .collect();
        let old = std::mem::replace(&mut self.kept_ids, ids);
        cx.default_global::<KeptTransfers>().replace(&old, kept)
    }

    /// List what the last run of the app left for this host. Nothing starts by itself.
    pub(crate) fn restore_kept(&mut self, cx: &mut Context<Self>) {
        let Ok(host) = uuid::Uuid::parse_str(&self.right.connection.id) else {
            return;
        };
        let server = Endpoint::Server(Side::Right);
        for kept in cx.default_global::<KeptTransfers>().take(host) {
            let (kind, from, to) = match kept.is_upload {
                true => (TransferKind::Upload, Endpoint::Local, server),
                false => (TransferKind::Download, server, Endpoint::Local),
            };
            let checkpoint = TransferCheckpoint::restore(kept.checkpoint);
            let (done, total) = checkpoint.progress();
            let (id, _) = self.begin_transfer(
                &kept.target_dir,
                &kept.name,
                kind,
                (from, &kept.source_path),
                to,
                None,
                checkpoint,
                cx,
            );
            if let Some(transfer) = self.transfers.remove(&id) {
                self.keep_stopped(id, transfer, true);
            }
            cx.emit(BrowserEvent::TransferProgress { id, done, total });
            cx.emit(BrowserEvent::TransferPaused { id });
        }
        self.update_kept(false, cx);
    }

    /// The app quits: pause what can go on after the next start, and forget the rest.
    pub(crate) fn keep_transfers(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Vec<tokio::sync::oneshot::Receiver<()>> {
        let (running, paused) = self.transfers_kept_on_quit(cx);
        for id in &running {
            if let Some(transfer) = self.transfers.remove(id) {
                self.keep_stopped(*id, transfer, true);
            }
        }
        if self.update_kept(true, cx) {
            for id in running.iter().chain(&paused) {
                if let Some(transfer) = self.stopped_transfers.remove(id) {
                    transfer.checkpoint.leave_part();
                }
            }
            let ids = std::mem::take(&mut self.kept_ids);
            cx.default_global::<KeptTransfers>().put_back(&ids);
        }
        let ended = self.forget_transfers();
        if running.is_empty() {
            return ended;
        }
        // The files of a folder that were on their way still have to be removed.
        self.finish_workers()
    }

    /// Stop everything and remove the part files, before the tab closes.
    /// Each server answers when it is done; until then its connection must stay.
    pub(crate) fn forget_transfers(&mut self) -> Vec<tokio::sync::oneshot::Receiver<()>> {
        let is_saving = |file: &FileEditSession| matches!(file.sync_state, SyncState::Uploading);
        if self.transfers.is_empty()
            && self.stopped_transfers.is_empty()
            && !self.open_files.values().any(is_saving)
        {
            return Vec::new();
        }
        for transfer in self
            .transfers
            .values()
            .chain(self.stopped_transfers.values())
        {
            transfer.cancel.store(true, Ordering::Relaxed);
            self.discard_part(transfer);
        }
        self.stopped_transfers.clear();
        self.finish_workers()
    }

    fn finish_workers(&self) -> Vec<tokio::sync::oneshot::Receiver<()>> {
        let servers = [Side::Left, Side::Right].map(|side| self.primary(side));
        servers
            .into_iter()
            .flatten()
            .map(|sftp| sftp.finish_transfers())
            .collect()
    }

    /// The stopped transfers of the browser this one replaces after a reconnect.
    pub(crate) fn adopt_stopped_transfers(&mut self, old: &mut Self) {
        // The new browser starts as the normal user, who must not go on with root's.
        let was_root = old.is_root();
        self.kept_ids.append(&mut old.kept_ids);
        for (id, transfer) in std::mem::take(&mut old.stopped_transfers) {
            if was_root && transfer.uses(Side::Right) {
                transfer.checkpoint.remove_local_part();
            } else {
                self.stopped_transfers.insert(id, transfer);
            }
        }
    }

    fn copy_entries(&mut self, pane: gpui::EntityId, items: &[EntryRef], cx: &mut Context<Self>) {
        let status = match items {
            [item] => trf!(
                "Copied {name}",
                name = item.path.rsplit(['/', '\\']).next().unwrap_or("")
            ),
            _ => trn!(items.len(), "Copied {count} item", "Copied {count} items"),
        };
        self.copied = Some((pane, items.to_vec()));
        cx.emit(BrowserEvent::StatusChanged(status));
    }

    /// Put what was copied into the folder the pane of `to` shows: a copy
    /// within the same pane, or a transfer from the other one.
    fn paste(&mut self, to: Endpoint, cx: &mut Context<Self>) {
        let Some((source_pane, items)) = self.copied.clone() else {
            cx.emit(BrowserEvent::StatusChanged(
                tr("Nothing to paste. Copy files first.").to_string(),
            ));
            return;
        };
        let Some(pane) = self.endpoint_pane(to).cloned() else {
            return;
        };
        if pane.entity_id() == source_pane {
            let pairs = paste_targets(&items, &pane.read(cx).path, |name| {
                pane.read(cx).entries.iter().any(|e| e.name == name)
            });
            self.copy_within(to, pairs, cx);
            return;
        }
        let from = self
            .opposite(to)
            .filter(|from| self.endpoint_pane(*from).map(Entity::entity_id) == Some(source_pane));
        let Some(from) = from else {
            cx.emit(BrowserEvent::StatusChanged(
                tr("The copied files are no longer shown here.").to_string(),
            ));
            return;
        };
        let sources = items
            .iter()
            .map(|item| Source::at(from, &item.path))
            .collect();
        self.request_transfers(sources, to, cx);
    }

    /// Copy each item to its path in the same place. On a server a file goes
    /// there and back through this computer: SFTP has no copy.
    fn copy_within(
        &mut self,
        at: Endpoint,
        pairs: Vec<(EntryRef, String)>,
        cx: &mut Context<Self>,
    ) {
        tracing::info!(count = pairs.len(), ?at, "copying within one place");
        let Endpoint::Server(side) = at else {
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { copy_local_items(&pairs) })
                    .await;
                this.update(cx, |browser, cx| {
                    let result = result.map_err(std::io::Error::other);
                    browser.local_fs_op(result, tr("Copied"), cx);
                })
                .ok();
            })
            .detach();
            return;
        };
        let Some(sftp) = self.primary(side) else {
            return;
        };
        let op = async move {
            let total = pairs.len();
            let mut errors = Vec::new();
            for (item, to) in pairs {
                if item.is_dir {
                    errors.push(trf!(
                        "{path}: folders can't be copied on the server",
                        path = item.path
                    ));
                    continue;
                }
                let local = scratch_file();
                let result = match sftp.download_file(item.path.clone(), local.clone()).await {
                    Ok(_) => sftp.upload_file(local.clone(), to).await,
                    Err(e) => Err(e),
                };
                let _ = std::fs::remove_file(&local);
                if let Err(e) = result {
                    tracing::warn!(path = %item.path, ?e, "copy on the server failed");
                    errors.push(format!("{}: {}", item.path, tr_error(&e)));
                }
            }
            batch_result(BatchAction::Copy, total, errors).map_err(anyhow::Error::msg)
        };
        self.remote_fs_op(side, op, tr("Copied"), cx);
    }

    fn request_transfers(&mut self, sources: Vec<Source>, to: Endpoint, cx: &mut Context<Self>) {
        let Some(first) = sources.first() else {
            return;
        };
        // This browser is still on screen, and takes keys and drops, while
        // the session connects again.
        if self.is_session_down && is_end_of_transfer(Side::Right, first.endpoint(), to) {
            cx.emit(BrowserEvent::Error(tr(SESSION_NOT_CONNECTED).to_string()));
            return;
        }
        let (target_dir, listed) = match self.target_listing(to, cx) {
            Ok(listing) => listing,
            Err(refusal) => {
                cx.emit(BrowserEvent::Error(refusal));
                return;
            }
        };
        let taking = transfers_with_a_name(&self.transfers, &self.stopped_transfers);
        let mut running = running_target_names(taking, to, &target_dir);
        for source in sources {
            let Some(name) = source.name() else { continue };
            // A server may name a file `..\x` or `C:\x`. Joined to the target
            // folder on this computer, such a name would leave that folder.
            if to == Endpoint::Local && !crate::ssh::is_single_local_component(&name) {
                tracing::warn!(
                    name,
                    "download refused, the name is not a plain file name here"
                );
                cx.emit(BrowserEvent::Error(unsafe_name_message(&name)));
                continue;
            }
            let existing = match to {
                Endpoint::Local => local_facts(&PathBuf::from(&target_dir).join(&name)),
                Endpoint::Server(_) => listed.get(&name).copied(),
            };
            // A transfer still on its way there counts as an item of that name.
            let existing = existing.or_else(|| {
                running
                    .contains(&name)
                    .then(|| self.source_facts(&source, cx))
            });
            let Some(existing) = existing else {
                self.start_transfer(source, to, &target_dir, &name, Default::default(), cx);
                running.insert(name);
                continue;
            };
            let conflict = TransferConflict {
                id: 0,
                name,
                from: source.endpoint(),
                to,
                target_label: self.endpoint_label(to),
                source_path: source.path(),
                target_dir: target_dir.clone(),
                source: self.source_facts(&source, cx),
                existing,
            };
            self.queue_transfer_conflict(conflict, cx);
        }
    }

    fn paused_transfers(&self) -> impl Iterator<Item = &LiveTransfer> {
        paused(&self.stopped_transfers)
    }

    /// The servers a task has to name. `None` when the session's own server
    /// says it all: a tab only has to tell apart what goes to the left one.
    fn transfer_route(&self, from: Endpoint, to: Endpoint) -> Option<String> {
        let left = Endpoint::Server(Side::Left);
        match (from, to) {
            (Endpoint::Server(_), Endpoint::Server(_)) => Some(copy_route(
                &self.endpoint_label(from),
                &self.endpoint_label(to),
            )),
            _ if from == left || to == left => Some(self.endpoint_label(left)),
            _ => None,
        }
    }

    fn primary(&self, side: Side) -> Option<SftpHandle> {
        self.side(side).map(|remote| remote.primary.clone())
    }

    fn start_transfer(
        &mut self,
        source: Source,
        to: Endpoint,
        target_dir: &str,
        name: &str,
        checkpoint: TransferCheckpoint,
        cx: &mut Context<Self>,
    ) {
        // The left server may have gone while a name conflict was being asked about.
        let not_connected = BrowserEvent::Error(tr(LEFT_NOT_CONNECTED).to_string());
        let from = source.endpoint();
        let source_path = source.path();
        match (source, to) {
            (Source::Local(local), Endpoint::Server(side)) => {
                let Some(sftp) = self.primary(side) else {
                    return cx.emit(not_connected);
                };
                let remote = format!("{}/{}", target_dir.trim_end_matches('/'), name);
                tracing::info!(?local, remote, ?side, "queuing upload");
                let route = self.transfer_route(from, to);
                let (id, cancel) = self.begin_transfer(
                    target_dir,
                    name,
                    TransferKind::Upload,
                    (from, &source_path),
                    to,
                    route,
                    checkpoint.clone(),
                    cx,
                );
                sftp.upload_resumable(local, remote, id, cancel, checkpoint);
            }
            (Source::Server(side, remote), Endpoint::Local) => {
                let Some(sftp) = self.primary(side) else {
                    return cx.emit(not_connected);
                };
                // A Unix name can be a whole path on Windows, and joining
                // it would write outside the chosen folder.
                if !crate::ssh::is_single_local_component(name) {
                    tracing::warn!(remote, name, "download refused: the name is a path here");
                    return cx.emit(BrowserEvent::Error(unsafe_name_message(name)));
                }
                let local = PathBuf::from(target_dir).join(name);
                tracing::info!(remote, ?local, ?side, "queuing download");
                let route = self.transfer_route(from, to);
                let (id, cancel) = self.begin_transfer(
                    target_dir,
                    name,
                    TransferKind::Download,
                    (from, &source_path),
                    to,
                    route,
                    checkpoint.clone(),
                    cx,
                );
                sftp.download_resumable(remote, local, id, cancel, checkpoint);
            }
            (Source::Server(from_side, _), Endpoint::Server(to_side)) => {
                let (Some(source), Some(target)) = (self.primary(from_side), self.primary(to_side))
                else {
                    return cx.emit(not_connected);
                };
                let remote = format!("{}/{}", target_dir.trim_end_matches('/'), name);
                let route = self.transfer_route(from, to);
                tracing::info!(source_path, remote, ?route, "queuing copy between servers");
                let (id, cancel) = self.begin_transfer(
                    target_dir,
                    name,
                    TransferKind::Copy,
                    (from, &source_path),
                    to,
                    route,
                    checkpoint,
                    cx,
                );
                // The target's worker pulls the files and reports the progress.
                target.relay(source, source_path.clone(), remote, id, cancel);
            }
            // Both panes never show this computer.
            (Source::Local(_), Endpoint::Local) => {}
        }
    }

    fn queue_transfer_conflict(&mut self, mut conflict: TransferConflict, cx: &mut Context<Self>) {
        self.next_conflict_id += 1;
        conflict.id = self.next_conflict_id;
        if self.transfer_conflicts.is_empty() {
            self.is_conflict_choice_for_all = false;
        }
        self.transfer_conflicts.push_back(conflict);
        // Announced every time: the app opens nothing while a dialog is up, and
        // a dialog that went away without an answer must not block the queue.
        cx.emit(BrowserEvent::TransferConflict);
    }

    /// The dialog was closed without an answer: skip that one conflict and ask
    /// about the others, whatever the "for all" box says.
    pub fn dismiss_transfer_conflict(&mut self, id: u64, cx: &mut Context<Self>) {
        self.is_conflict_choice_for_all = false;
        self.resolve_transfer_conflict(id, ConflictChoice::Skip, cx);
    }

    /// The conflict the user has to answer next.
    pub fn pending_transfer_conflict(&self) -> Option<&TransferConflict> {
        self.transfer_conflicts.front()
    }

    pub fn transfer_conflict_count(&self) -> usize {
        self.transfer_conflicts.len()
    }

    /// Apply the user's answer to conflict `id`, and to every other waiting
    /// conflict when the "for all" box is ticked. Does nothing when `id` is
    /// no longer the one being asked about.
    pub fn resolve_transfer_conflict(
        &mut self,
        id: u64,
        choice: ConflictChoice,
        cx: &mut Context<Self>,
    ) {
        if self.pending_transfer_conflict().map(|c| c.id) != Some(id) {
            return;
        }
        let count = if self.is_conflict_choice_for_all {
            self.transfer_conflicts.len()
        } else {
            1
        };
        let resolved: Vec<TransferConflict> = self.transfer_conflicts.drain(..count).collect();
        let mut taken = TakenNames::new();
        for conflict in resolved {
            self.apply_conflict_choice(conflict, choice, &mut taken, cx);
        }
        self.is_conflict_choice_for_all = false;
        if !self.transfer_conflicts.is_empty() {
            cx.emit(BrowserEvent::TransferConflict);
        }
    }

    fn apply_conflict_choice(
        &mut self,
        conflict: TransferConflict,
        choice: ConflictChoice,
        taken: &mut TakenNames,
        cx: &mut Context<Self>,
    ) {
        let name = match choice {
            ConflictChoice::Overwrite if conflict.can_overwrite() => conflict.name.clone(),
            ConflictChoice::KeepBoth => self.free_target_name(&conflict, taken, cx),
            // Also an "overwrite all" that reaches a file-versus-folder pair.
            ConflictChoice::Overwrite | ConflictChoice::Skip => {
                tracing::info!(name = %conflict.name, "transfer skipped, name is taken");
                cx.emit(BrowserEvent::StatusChanged(trf!(
                    "Skipped: {name}",
                    name = conflict.name
                )));
                return;
            }
        };
        let source = Source::at(conflict.from, &conflict.source_path);
        self.start_transfer(
            source,
            conflict.to,
            &conflict.target_dir,
            &name,
            Default::default(),
            cx,
        );
    }

    /// A name for "keep both" that nothing in the target folder uses. The
    /// names taken per folder are built once per answer, not once per conflict.
    fn free_target_name(
        &self,
        conflict: &TransferConflict,
        taken: &mut TakenNames,
        cx: &App,
    ) -> String {
        let is_folder = conflict.source.is_folder;
        let key = (conflict.to, PathBuf::from(&conflict.target_dir));
        if !taken.contains_key(&key) {
            let Some(names) = self.target_names(conflict, cx) else {
                // The server is gone; the transfer then says so and nothing is sent.
                return conflict.name.clone();
            };
            taken.insert(key.clone(), names);
        }
        let names = taken.entry(key).or_default();
        let dir = PathBuf::from(&conflict.target_dir);
        let is_local = conflict.to == Endpoint::Local;
        let name = free_name(&conflict.name, is_folder, |name| {
            names.contains(name) || (is_local && dir.join(name).symlink_metadata().is_ok())
        });
        names.insert(name.clone());
        name
    }

    /// The names running and paused transfers write into the conflict's folder, plus the
    /// folder's listing when it is on a server. None when that server is gone.
    fn target_names(&self, conflict: &TransferConflict, cx: &App) -> Option<HashSet<String>> {
        let taking = transfers_with_a_name(&self.transfers, &self.stopped_transfers);
        let mut names = running_target_names(taking, conflict.to, &conflict.target_dir);
        let Endpoint::Server(side) = conflict.to else {
            return Some(names);
        };
        let target = self.side(side)?;
        // The pane may have moved on since the question was asked.
        let pane = target.pane.read(cx);
        let entries: &[FileEntry] = if is_same_dir(&pane.path, &conflict.target_dir) {
            &pane.entries
        } else {
            target
                .cache_get(&conflict.target_dir)
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        names.extend(entries.iter().map(|e| e.name.clone()));
        Some(names)
    }

    /// Make sure a local copy of `remote` exists for an outbound drag.
    ///
    /// Called whenever the user shows interest in a file: hovering it, picking
    /// it, or starting to drag it. The pane owns the answer to "is there a copy
    /// already", so all this does is decide whether to fetch one.
    fn warm_dragout(&mut self, remote: String, cx: &mut Context<Self>) {
        let pane = self.right.pane.read(cx);
        if pane.has_fresh_staged(&remote) {
            return;
        }
        let is_staging = self
            .dragout_task
            .as_ref()
            .is_some_and(|task| !task.is_ready())
            && self.dragout_staging.as_ref().map(|(path, _)| path) == Some(&remote);
        if is_staging {
            return;
        }
        let Some(entry) = pane.entry_at(&remote) else {
            return;
        };
        if crate::ui::file_pane::dragout_refusal(entry).is_some() {
            return;
        }
        let (size, mtime) = (entry.size, entry.mtime);
        self.start_staging(remote, size, mtime, cx);
    }

    /// Where `remote` will be staged, with its parent directories in place.
    fn staging_target(&self, remote: &str) -> Option<PathBuf> {
        let staged = dragout_path(&self.right.connection.id, std::path::Path::new(remote))
            .inspect_err(
                |e| tracing::warn!(target: "flint::dragout", remote, "bad staging path: {e}"),
            )
            .ok()?;
        if let Some(parent) = staged.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                tracing::warn!(target: "flint::dragout", ?e, "failed to create staging dirs");
                return None;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        Some(staged)
    }

    /// Copy the small files of a freshly listed directory in one batch, so
    /// dragging one out lands instantly instead of waiting on a round trip.
    ///
    /// Smallest first and stopped at [`DRAGOUT_PREFETCH_BUDGET`]: these copies
    /// are made for files that may never be dragged anywhere.
    fn prefetch_dragout(&mut self, parent: &str, entries: &[FileEntry], cx: &mut Context<Self>) {
        let Some(prefetch) = self.right.prefetch.clone() else {
            return;
        };
        if self.right.pane.read(cx).path != parent {
            return;
        }

        let mut candidates: Vec<&FileEntry> = entries
            .iter()
            .filter(|e| !e.opens_as_folder() && e.size <= DRAGOUT_PREFETCH_MAX_FILE)
            .collect();
        candidates.sort_by_key(|e| e.size);

        let mut budget = DRAGOUT_PREFETCH_BUDGET;
        let mut planned = Vec::new();
        // Files staged before count too, so a revisit checks no more files
        // than a first visit.
        for entry in candidates.into_iter().take(DRAGOUT_PREFETCH_MAX_FILES) {
            let cost = entry.size.max(DRAGOUT_PREFETCH_MIN_COST);
            if cost > budget {
                break;
            }
            budget -= cost;
            let remote = format!("{}/{}", parent.trim_end_matches('/'), entry.name);
            if self.right.pane.read(cx).has_fresh_staged(&remote) {
                continue;
            }
            let Some(staged) = self.staging_target(&remote) else {
                continue;
            };
            planned.push((remote, staged, entry.size, entry.mtime));
        }
        if planned.is_empty() {
            return;
        }

        let items: Vec<StageItem> = planned
            .iter()
            .map(|(remote, staged, size, _)| StageItem {
                remote: remote.clone(),
                local: staging_part_path(staged),
                size: *size,
            })
            .collect();
        let remote_pane = self.right.pane.clone();
        let started = std::time::Instant::now();
        tracing::debug!(target: "flint::dragout", parent, files = planned.len(), "prefetching directory");

        self.dragout_batch_task = Some(cx.spawn(async move |_, cx| {
            let done: HashSet<String> = prefetch.stage_files(items).await.into_iter().collect();
            let staged: Vec<_> = planned
                .into_iter()
                .filter(|(remote, ..)| done.contains(remote))
                .filter(|(_, staged, ..)| {
                    std::fs::rename(staging_part_path(staged), staged).is_ok()
                })
                .collect();
            tracing::debug!(
                target: "flint::dragout",
                files = staged.len(),
                ms = started.elapsed().as_millis(),
                "directory prefetched",
            );
            remote_pane.update(cx, |pane, _| {
                for (remote, local, size, mtime) in staged {
                    pane.set_staged_dragout(remote, StagedFile { local, size, mtime });
                }
            });
        }));
    }

    /// Copy `remote` into the staging area. The copy goes over the prefetch
    /// channel so it never queues ahead of a transfer the user asked for, and
    /// lands under a temporary name first: a staging fetch writes in place, so
    /// a half-fetched file at the final path would look finished to a drag.
    fn start_staging(&mut self, remote: String, size: u64, mtime: u32, cx: &mut Context<Self>) {
        let Some(staged) = self.staging_target(&remote) else {
            return;
        };
        // Its own part name: a canceled copy of the same file removes only its own.
        let attempt = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
        let part = staged.with_file_name(format!(
            "{}.flint-part-{attempt}",
            staged.file_name().unwrap_or_default().to_string_lossy()
        ));
        let sftp = self
            .right
            .prefetch
            .clone()
            .unwrap_or_else(|| self.right.primary.clone());
        let remote_pane = self.right.pane.clone();
        let started = std::time::Instant::now();
        tracing::debug!(target: "flint::dragout", remote, size, "staging for drag-out");

        let cancel = CancelFlag::default();
        if let Some((_, old)) = self
            .dragout_staging
            .replace((remote.clone(), cancel.clone()))
        {
            old.store(true, Ordering::Relaxed);
        }
        self.dragout_task = Some(cx.spawn(async move |_, cx| {
            // The worker removes the part file of a copy that failed or was canceled.
            if let Err(e) = sftp
                .stage_file(remote.clone(), part.clone(), size, cancel)
                .await
            {
                tracing::debug!(target: "flint::dragout", remote, "staging stopped: {e}");
                return;
            }
            if let Err(e) = std::fs::rename(&part, &staged) {
                tracing::warn!(target: "flint::dragout", ?e, "failed to publish staged file");
                let _ = std::fs::remove_file(&part);
                return;
            }
            tracing::debug!(
                target: "flint::dragout",
                remote,
                ms = started.elapsed().as_millis(),
                "staged",
            );
            remote_pane.update(cx, |pane, _| {
                pane.set_staged_dragout(
                    remote,
                    StagedFile {
                        local: staged,
                        size,
                        mtime,
                    },
                )
            });
        }));
    }

    /// Upload files dropped from the OS to the server that side shows.
    /// Files dropped on the session's terminal go to the folder its file
    /// pane shows. Returns that folder, or `None` when nothing was sent.
    pub(crate) fn upload_from_terminal(
        &mut self,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let pane = self.right.pane.read(cx);
        if self.is_session_down || !pane.is_listed() {
            cx.emit(BrowserEvent::Error(tr(SESSION_NOT_CONNECTED).to_string()));
            return None;
        }
        let dir = pane.path.clone();
        self.upload_paths(Side::Right, paths, cx);
        Some(dir)
    }

    /// How to upload something of flint's own, and the home folder it goes under.
    /// Never as root: the programs of the signed-in user have to read it.
    pub(crate) fn upload_home(&self) -> (SftpHandle, String) {
        let signed_in = self.right.signed_in.as_ref();
        let sftp = signed_in.map_or(&self.right.primary, |channels| &channels.primary);
        (sftp.clone(), self.home_dir.clone())
    }

    fn upload_paths(&mut self, side: Side, paths: &[PathBuf], cx: &mut Context<Self>) {
        let sources = paths
            .iter()
            .map(|path| Source::Local(path.clone()))
            .collect();
        self.request_transfers(sources, Endpoint::Server(side), cx);
    }

    fn is_too_large_to_open(&self, remote: &str, cx: &App) -> bool {
        self.right
            .pane
            .read(cx)
            .entry_at(remote)
            .is_some_and(|e| e.size > crate::ui::file_pane::DRAGOUT_MAX_BYTES)
    }

    /// Open the file in the built-in editor, unless the listing already tells
    /// that it is too large for it.
    fn edit_remote_file(&mut self, remote: String, cx: &mut Context<Self>) {
        let size = self.right.pane.read(cx).entry_at(&remote).map(|e| e.size);
        if size.is_some_and(|size| size > EDIT_MAX_BYTES) {
            let name = remote_file_name(&remote);
            cx.emit(BrowserEvent::Error(NotEditable::TooLarge.message(&name)));
            return;
        }
        self.open_remote_file(remote, OpenWith::Editor, cx);
    }

    fn open_remote_file(&mut self, remote: String, opens_with: OpenWith, cx: &mut Context<Self>) {
        let filename = remote_file_name(&remote);
        let local = match sftp_cache_path(&self.right.connection.id, std::path::Path::new(&remote))
        {
            Ok(path) => path,
            Err(e) => {
                tracing::warn!(target: "flint::file_edit", remote, "bad cache path: {e}");
                cx.emit(BrowserEvent::Error(trf!(
                    "Could not open {filename}: {error}",
                    filename = filename,
                    error = tr_error(e)
                )));
                return;
            }
        };

        if self.is_too_large_to_open(&remote, cx) {
            cx.emit(BrowserEvent::Error(tr(TOO_LARGE_TO_OPEN).to_string()));
            return;
        }

        // Creating the parent dirs takes milliseconds, so it runs on the GPUI thread.
        if let Some(parent) = local.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                tracing::warn!(target: "flint::file_edit", ?e, "failed to create cache dirs");
                cx.emit(BrowserEvent::Error(trf!(
                    "Could not open {filename}: {error}",
                    filename = filename,
                    error = tr_error(&e)
                )));
                return;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }

        if opens_with == OpenWith::PickedApp && crate::file_open::association_key(&local).is_none()
        {
            cx.emit(BrowserEvent::Error(
                tr("Cannot determine file type").to_string(),
            ));
            return;
        }
        self.check_and_open(remote, local, opens_with, None, cx);
    }

    /// Compare the copy at `local` with the host, then open the right one.
    /// `discarded_mtime` names the local version the user agreed to lose.
    fn check_and_open(
        &mut self,
        remote: String,
        local: PathBuf,
        opens_with: OpenWith,
        discarded_mtime: Option<std::time::SystemTime>,
        cx: &mut Context<Self>,
    ) {
        let filename = remote_file_name(&remote);
        let tracked = self.open_files.get(&local);
        match tracked.map(|session| &session.sync_state) {
            Some(SyncState::Uploading) => {
                cx.emit(BrowserEvent::StatusChanged(trf!(
                    "{filename} is still syncing. Open it again in a moment.",
                    filename = filename
                )));
                return;
            }
            Some(SyncState::Conflict) => {
                cx.emit(BrowserEvent::ReopenQuestion {
                    local,
                    reopened: None,
                });
                return;
            }
            _ => {}
        }

        let is_cached = local.exists();
        // Only a copy that is still here can be opened on the word of a stat.
        let known_mtime = tracked
            .filter(|_| is_cached && discarded_mtime.is_none())
            .and_then(|session| session.original_remote_mtime);

        let remote_path = PathBuf::from(&remote);
        if !self.in_flight_downloads.insert(remote_path.clone()) {
            cx.emit(BrowserEvent::StatusChanged(
                tr("Already downloading…").to_string(),
            ));
            return;
        }
        cx.emit(BrowserEvent::StatusChanged(if is_cached {
            trf!("Checking {filename} on the host…", filename = filename)
        } else {
            trf!("Downloading {filename}…", filename = filename)
        }));

        let sftp = self.right.primary.clone();
        let executor = cx.background_executor().clone();
        // detach: download must complete even if the user navigates away before it finishes
        cx.spawn(async move |this, cx| {
            let fresh = fresh_copy_path(&local);
            let result =
                fetch_host_copy(&sftp, &executor, &remote, &local, &fresh, known_mtime).await;
            this.update(cx, |browser, cx| {
                browser.in_flight_downloads.remove(&remote_path);
                match result {
                    Ok(HostCopy::Unchanged) => browser.open_local_copy(&local, opens_with, cx),
                    Ok(HostCopy::Fetched {
                        mtime,
                        same_as_local,
                    }) => {
                        let reopened = ReopenedFile {
                            remote,
                            remote_mtime: mtime,
                            local_mtime: local_mtime(&local),
                            opens_with,
                        };
                        browser.open_fetched_file(
                            local.clone(),
                            &fresh,
                            reopened,
                            same_as_local,
                            discarded_mtime,
                            cx,
                        );
                    }
                    Err(e) => {
                        tracing::warn!(target: "flint::file_edit", ?e, remote, "could not get the host's version");
                        cx.emit(BrowserEvent::Error(if is_cached {
                            trf!(
                                "Could not get {filename} from the host, so it was not opened: {error}",
                                filename = filename,
                                error = tr_error(&e)
                            )
                        } else {
                            trf!(
                                "Could not download {filename}: {error}",
                                filename = filename,
                                error = tr_error(&e)
                            )
                        }));
                    }
                }
            })
            .ok();
            // Gone already when it took the place of the local copy.
            let _ = std::fs::remove_file(&fresh);
        })
        .detach();
    }

    /// The host's version is at `fresh`: open it or the local copy, or ask.
    fn open_fetched_file(
        &mut self,
        local: PathBuf,
        fresh: &std::path::Path,
        reopened: ReopenedFile,
        same_as_local: Option<std::time::SystemTime>,
        discarded_mtime: Option<std::time::SystemTime>,
        cx: &mut Context<Self>,
    ) {
        let filename = remote_file_name(&reopened.remote);
        let current = reopened.local_mtime;
        let tracked = self.open_files.get(&local);
        // A save during the download started a sync of its own.
        if tracked.is_some_and(|session| session.sync_state.is_unfinished()) {
            cx.emit(BrowserEvent::StatusChanged(trf!(
                "{filename} changed while it was opened. Open it again.",
                filename = filename
            )));
            return;
        }
        let has_no_edits = tracked.is_some_and(|session| {
            !is_unsent(
                &session.sync_state,
                current,
                session.last_synced_local_mtime,
            )
        });
        let is_same = same_as_local.is_some() && same_as_local == current;
        let is_disposable =
            has_no_edits || (discarded_mtime.is_some() && discarded_mtime == current);

        let synced_mtime = match reopen_step(current.is_some(), is_same, is_disposable) {
            ReopenStep::OpenLocal => current,
            ReopenStep::Replace => {
                if let Err(e) = std::fs::rename(fresh, &local) {
                    tracing::warn!(target: "flint::file_edit", ?e, local = %local.display(), "could not replace the local copy");
                    cx.emit(BrowserEvent::Error(trf!(
                        "Could not open {filename}: {error}",
                        filename = filename,
                        error = tr_error(&e)
                    )));
                    return;
                }
                // The watcher sees the rename; this mtime tells it that nobody edited.
                local_mtime(&local)
            }
            ReopenStep::Ask => {
                cx.emit(BrowserEvent::ReopenQuestion {
                    local,
                    reopened: Some(reopened),
                });
                return;
            }
        };
        // Tracked first: the editor sends a save only for a tracked file.
        self.track_file(
            reopened.remote,
            local.clone(),
            reopened.remote_mtime,
            synced_mtime,
            cx,
        );
        self.open_local_copy(&local, reopened.opens_with, cx);
    }

    /// Show `path` in the session's pane, as if it was typed there.
    pub(crate) fn open_session_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.on_remote_event(Side::Right, &FilePaneEvent::NavigateTo(path), cx);
        cx.notify();
    }

    /// The user keeps the local copy. It stays unsent until the next save.
    pub fn open_my_copy(&mut self, local: PathBuf, reopened: ReopenedFile, cx: &mut Context<Self>) {
        self.track_file(
            reopened.remote,
            local.clone(),
            reopened.remote_mtime,
            None,
            cx,
        );
        self.open_local_copy(&local, reopened.opens_with, cx);
    }

    /// The user gives up the local copy as it was when the question was asked.
    pub fn reload_reopened(
        &mut self,
        local: PathBuf,
        reopened: ReopenedFile,
        cx: &mut Context<Self>,
    ) {
        // This is the answer, so the conflict must not be asked about again. The
        // old remote mtime stays: a save during the download is a new conflict.
        if let Some(session) = self.open_files.get_mut(&local) {
            if matches!(session.sync_state, SyncState::Conflict) {
                session.sync_state = SyncState::Idle;
                self.refresh_sync_states(cx);
            }
        }
        self.check_and_open(
            reopened.remote,
            local,
            reopened.opens_with,
            reopened.local_mtime,
            cx,
        );
    }

    fn open_local_copy(
        &mut self,
        local: &std::path::Path,
        opens_with: OpenWith,
        cx: &mut Context<Self>,
    ) {
        if opens_with == OpenWith::Editor {
            self.show_in_editor(local, cx);
            return;
        }
        if opens_with == OpenWith::UsualApp {
            let opened = crate::file_open::open_with_association_or_default(
                local,
                &self.file_associations.borrow(),
            );
            match opened {
                Ok(()) => {
                    cx.emit(BrowserEvent::StatusChanged(tr("Opened").to_string()));
                    return;
                }
                Err(OpenError::NoHandler) => {}
                Err(e) => {
                    let filename = local.file_name().unwrap_or_default().to_string_lossy();
                    cx.emit(BrowserEvent::Error(trf!(
                        "Could not open {filename}: {error}",
                        filename = filename,
                        error = tr_error(&e)
                    )));
                    return;
                }
            }
        }
        cx.emit(match crate::file_open::association_key(local) {
            Some(extension) => BrowserEvent::RequestPickerForFile {
                extension,
                local: local.to_path_buf(),
            },
            None => BrowserEvent::Error(tr(NO_APP_FOR_FILE).to_string()),
        });
    }

    /// Watch `local` for edits, or bring a file already watched up to date.
    /// Without `synced_mtime` the copy counts as unsent.
    fn track_file(
        &mut self,
        remote: String,
        local: PathBuf,
        remote_mtime: Option<u32>,
        synced_mtime: Option<std::time::SystemTime>,
        cx: &mut Context<Self>,
    ) {
        let is_root = self.is_root();
        if let Some(session) = self.open_files.get_mut(&local) {
            session.is_root = is_root;
            session.original_remote_mtime = remote_mtime;
            session.last_synced_local_mtime = synced_mtime;
            session.is_save_unfinished = false;
            session.sync_state = SyncState::Idle;
            self.refresh_sync_states(cx);
            return;
        }
        let filename = remote_file_name(&remote);
        match FileEditSession::new(remote, local.clone(), remote_mtime, cx) {
            Ok(mut session) => {
                session.last_synced_local_mtime = synced_mtime;
                session.is_root = is_root;
                self.open_files.insert(local, session);
            }
            Err(e) => {
                tracing::warn!(target: "flint::file_edit", ?e, "failed to start file watcher");
                cx.emit(BrowserEvent::Error(trf!(
                    "Could not watch {filename} for changes: {error}",
                    filename = filename,
                    error = tr_error(&e)
                )));
            }
        }
    }

    /// Files open for editing whose local copy holds edits the host does not have.
    pub fn unsent_edits(&self) -> usize {
        self.unsent_paths().count()
    }

    fn unsent_paths(&self) -> impl Iterator<Item = &PathBuf> {
        let unsent = self.open_files.iter().filter(|(local, session)| {
            is_unsent(
                &session.sync_state,
                local_mtime(local),
                session.last_synced_local_mtime,
            )
        });
        unsent.map(|(local, _)| local)
    }

    /// How many there are and where: the file, or for several the folder they
    /// are all in.
    pub fn unsent_location(&self) -> Option<(usize, PathBuf)> {
        let paths: Vec<&PathBuf> = self.unsent_paths().collect();
        let path = match paths.as_slice() {
            [] => return None,
            [file] => file.to_path_buf(),
            _ => flint_cache_root("sftp", &self.right.connection.id)?,
        };
        Some((paths.len(), path))
    }

    pub(crate) fn on_file_changed(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        let is_root = self.is_root();
        let Some(session) = self.open_files.get_mut(&local) else {
            return;
        };

        match session.sync_state {
            // Asked again: the dialog may have been lost to a second conflict.
            SyncState::Conflict => {
                cx.emit(BrowserEvent::ConflictDetected { local });
                return;
            }
            SyncState::Uploading => {
                session.pending_resync = true;
                return;
            }
            _ => {}
        }
        // A reload from the host leaves the file as it was last synced.
        // Read before the upload: a save while it runs must count as unsaved.
        let uploaded_mtime = local_mtime(&local);
        if !has_unsaved_changes(uploaded_mtime, session.last_synced_local_mtime) {
            return;
        }
        if needs_root(session.is_root, is_root) {
            let message = needs_root_message(&session.remote);
            session.sync_state = SyncState::Error(message.clone());
            cx.emit(BrowserEvent::Error(message));
            self.refresh_sync_states(cx);
            return;
        }

        let remote = session.remote.clone();
        let saved_mtime = session.original_remote_mtime;
        session.sync_state = SyncState::Uploading;
        session.pending_resync = false;
        self.refresh_sync_states(cx);

        tracing::debug!(target: "flint::file_edit", local = %local.display(), remote, "queuing upload");

        let sftp = self.right.primary.clone();
        cx.spawn(async move |this, cx| {
            let current_mtime = match sftp.stat_file(remote.clone()).await {
                Ok(mtime) => mtime,
                Err(e) => {
                    tracing::warn!(target: "flint::file_edit", ?e, "stat failed before upload");
                    this.update(cx, |browser, cx| {
                        if let Some(session) = browser.open_files.get_mut(&local) {
                            session.sync_state = SyncState::Error(e.to_string());
                        }
                        browser.refresh_sync_states(cx);
                        cx.emit(BrowserEvent::Error(trf!(
                            "Sync failed: {error}",
                            error = tr_error(&e)
                        )));
                    })
                    .ok();
                    return;
                }
            };

            if is_remote_edited(saved_mtime, current_mtime) {
                tracing::warn!(
                    target: "flint::file_edit",
                    remote,
                    ?saved_mtime,
                    ?current_mtime,
                    "remote mtime changed, conflict",
                );
                this.update(cx, |browser, cx| {
                    if let Some(session) = browser.open_files.get_mut(&local) {
                        session.sync_state = SyncState::Conflict;
                    }
                    browser.refresh_sync_states(cx);
                    cx.emit(BrowserEvent::ConflictDetected {
                        local: local.clone(),
                    });
                })
                .ok();
                return;
            }

            this.update(cx, |browser, _| browser.note_save_started(&local))
                .ok();
            match sftp.upload_file(local.clone(), remote.clone()).await {
                Ok(()) => {
                    tracing::info!(target: "flint::file_edit", remote, "upload complete");
                    let new_mtime = sftp.stat_file(remote).await.ok().flatten();
                    this.update(cx, |browser, cx| {
                        let is_pending = browser.mark_uploaded(&local, new_mtime, uploaded_mtime);
                        browser.refresh_sync_states(cx);
                        if is_pending {
                            browser.on_file_changed(local, cx);
                        }
                    })
                    .ok();
                }
                Err(e) => {
                    tracing::warn!(target: "flint::file_edit", ?e, remote, "upload failed");
                    this.update(cx, |browser, cx| {
                        let is_pending = browser.mark_upload_failed(&local, e.to_string());
                        browser.refresh_sync_states(cx);
                        cx.emit(BrowserEvent::Error(trf!(
                            "Sync failed: {error}",
                            error = tr_error(&e)
                        )));
                        if is_pending {
                            browser.on_file_changed(local.clone(), cx);
                        }
                    })
                    .ok();
                    // Refused before it wrote anything, as without the right to write there.
                    let now = sftp.stat_file(remote).await;
                    if now.is_ok_and(|now| !is_remote_edited(saved_mtime, now)) {
                        this.update(cx, |browser, _| browser.note_host_untouched(&local))
                            .ok();
                    }
                }
            }
        })
        .detach();
    }

    pub fn resolve_conflict_overwrite(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        let is_root = self.is_root();
        let Some(session) = self.open_files.get_mut(&local) else {
            return;
        };
        if needs_root(session.is_root, is_root) {
            cx.emit(BrowserEvent::Error(needs_root_message(&session.remote)));
            return;
        }
        let remote = session.remote.clone();
        session.sync_state = SyncState::Uploading;
        self.note_save_started(&local);
        self.refresh_sync_states(cx);
        let uploaded_mtime = local_mtime(&local);
        let sftp = self.right.primary.clone();
        cx.spawn(async move |this, cx| {
            match sftp.upload_file(local.clone(), remote.clone()).await {
                Ok(()) => {
                    let new_mtime = sftp.stat_file(remote).await.ok().flatten();
                    this.update(cx, |browser, cx| {
                        let is_pending = browser.mark_uploaded(&local, new_mtime, uploaded_mtime);
                        browser.refresh_sync_states(cx);
                        cx.emit(BrowserEvent::StatusChanged(
                            tr("Uploaded your version").to_string(),
                        ));
                        if is_pending {
                            browser.on_file_changed(local, cx);
                        }
                    })
                    .ok();
                }
                Err(e) => {
                    tracing::warn!(target: "flint::file_edit", ?e, "overwrite upload failed");
                    this.update(cx, |browser, cx| {
                        let is_pending = browser.mark_upload_failed(&local, e.to_string());
                        browser.refresh_sync_states(cx);
                        cx.emit(BrowserEvent::Error(trf!(
                            "Upload failed: {error}",
                            error = tr_error(&e)
                        )));
                        if is_pending {
                            browser.on_file_changed(local, cx);
                        }
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    pub fn resolve_conflict_reload(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        let Some(session) = self.open_files.get(&local) else {
            return;
        };
        let reopened = ReopenedFile {
            remote: session.remote.clone(),
            remote_mtime: session.original_remote_mtime,
            local_mtime: local_mtime(&local),
            // The version from the host belongs where the user edits.
            opens_with: if self.is_in_editor(&local, cx) {
                OpenWith::Editor
            } else {
                OpenWith::UsualApp
            },
        };
        self.reload_reopened(local, reopened, cx);
    }

    pub fn resolve_conflict_cancel(&mut self, local: &std::path::Path, cx: &mut Context<Self>) {
        if let Some(session) = self.open_files.get_mut(local) {
            session.sync_state = SyncState::Idle;
        }
        self.refresh_sync_states(cx);
    }

    fn note_save_started(&mut self, local: &std::path::Path) {
        if let Some(session) = self.open_files.get_mut(local) {
            session.is_save_unfinished = true;
        }
    }

    /// Not while another save is on its way.
    fn note_host_untouched(&mut self, local: &std::path::Path) {
        let session = self.open_files.get_mut(local);
        if let Some(session) = session.filter(|s| matches!(s.sync_state, SyncState::Error(_))) {
            session.is_save_unfinished = false;
        }
    }

    /// The host may hold only the start of the last save of `local`.
    pub(crate) fn is_save_unfinished(&self, local: &std::path::Path) -> bool {
        let session = self.open_files.get(local);
        session.is_some_and(|session| session.is_save_unfinished)
    }

    /// An upload of `local` ended well: record what is on the server now.
    /// `local_mtime` is the file's mtime read before the upload started.
    /// Returns whether the file was saved again while the upload ran, which
    /// the caller answers with another upload.
    fn mark_uploaded(
        &mut self,
        local: &std::path::Path,
        remote_mtime: Option<u32>,
        local_mtime: Option<std::time::SystemTime>,
    ) -> bool {
        let Some(session) = self.open_files.get_mut(local) else {
            return false;
        };
        session.original_remote_mtime = remote_mtime;
        session.last_synced_local_mtime = local_mtime;
        session.is_save_unfinished = false;
        session.sync_state = SyncState::Synced {
            at: std::time::SystemTime::now(),
        };
        std::mem::take(&mut session.pending_resync)
    }

    /// The failed counterpart of [`Self::mark_uploaded`].
    fn mark_upload_failed(&mut self, local: &std::path::Path, reason: String) -> bool {
        let Some(session) = self.open_files.get_mut(local) else {
            return false;
        };
        session.sync_state = SyncState::Error(reason);
        std::mem::take(&mut session.pending_resync)
    }

    /// Give up the files open for editing to the browser that replaces this one.
    pub fn take_open_files(&mut self) -> HashMap<PathBuf, FileEditSession> {
        std::mem::take(&mut self.open_files)
    }

    /// Watch the files the replaced browser had open, and upload what was
    /// saved while the connection was down.
    pub fn adopt_open_files(
        &mut self,
        files: HashMap<PathBuf, FileEditSession>,
        cx: &mut Context<Self>,
    ) {
        for (local, old) in files {
            // None is a copy the user chose to keep: it waits for their next save.
            let is_unsent = matches!(old.sync_state, SyncState::Error(_) | SyncState::Uploading)
                || old.pending_resync
                || (old.last_synced_local_mtime.is_some()
                    && has_unsaved_changes(local_mtime(&local), old.last_synced_local_mtime));
            match FileEditSession::new(old.remote, local.clone(), old.original_remote_mtime, cx) {
                Ok(mut session) => {
                    session.last_synced_local_mtime = old.last_synced_local_mtime;
                    session.is_root = old.is_root;
                    session.is_save_unfinished = old.is_save_unfinished;
                    // An upload or reload in flight ended with the old connection.
                    if matches!(old.sync_state, SyncState::Conflict) {
                        session.sync_state = SyncState::Conflict;
                    }
                    self.open_files.insert(local.clone(), session);
                    if is_unsent {
                        self.on_file_changed(local, cx);
                    }
                }
                // The file stays in the cache: only tracked files are ever removed.
                Err(e) => {
                    tracing::warn!(target: "flint::file_edit", ?e, local = %local.display(), "failed to watch file again after reconnect");
                }
            }
        }
        self.refresh_sync_states(cx);
    }

    pub fn cleanup_on_disconnect(&mut self, cx: &mut Context<Self>) -> PreservedFiles {
        self.rescue_editor(cx);
        self.editor = None;
        self.forget_transfers();
        self.update_kept(false, cx);
        // Without a cache folder nothing was ever written, see `flint_cache_path`.
        let cache_root = flint_cache_root("sftp", &self.right.connection.id);

        let mut preserved_count = 0usize;

        // Only files known to be synced go. The cache may hold edits this
        // browser does not track, such as those kept from an earlier session.
        for (local, session) in std::mem::take(&mut self.open_files) {
            if is_unsent(
                &session.sync_state,
                local_mtime(&local),
                session.last_synced_local_mtime,
            ) {
                preserved_count += 1;
            } else if std::fs::remove_file(&local).is_ok() {
                if let Some(root) = &cache_root {
                    remove_empty_parents(&local, root);
                }
            }
            // The session drops here, and its watcher and bridge task with it.
        }

        // Staged drag-out copies are throwaway, so they go regardless.
        if let Some(staged) = flint_cache_root("dragout", &self.right.connection.id) {
            let _ = std::fs::remove_dir_all(staged);
        }

        PreservedFiles {
            count: preserved_count,
            cache_root: cache_root.unwrap_or_default(),
        }
    }

    fn refresh_sync_states(&self, cx: &mut Context<Self>) {
        let states: HashMap<String, SyncIndicator> = self
            .open_files
            .values()
            .filter_map(|session| {
                let indicator = match &session.sync_state {
                    SyncState::Idle => return None,
                    SyncState::Uploading => SyncIndicator::Uploading,
                    SyncState::Synced { at } => SyncIndicator::Synced { at: *at },
                    SyncState::Conflict => SyncIndicator::Conflict,
                    SyncState::Error(_) => SyncIndicator::Error,
                };
                Some((session.remote.clone(), indicator))
            })
            .collect();
        self.right.pane.update(cx, |pane, cx| {
            pane.set_sync_states(states, cx);
        });
        self.refresh_editor_state(cx);
    }
}

impl SftpBrowser {
    /// Show the copy at `local` in the built-in editor. A file that is open
    /// there gets the new version, another one is asked about first.
    fn show_in_editor(&mut self, local: &std::path::Path, cx: &mut Context<Self>) {
        // Without a watched file a save would go nowhere.
        let Some(session) = self.open_files.get(local) else {
            return;
        };
        if let Some(editor) = self.editor() {
            if editor.read(cx).local() == local {
                editor.update(cx, |editor, cx| editor.read_disk_again(cx));
                return;
            }
            if editor.read(cx).is_changed(cx) {
                editor.update(cx, |editor, cx| editor.leave_for(local.to_path_buf(), cx));
                return;
            }
        }
        match FileEditor::open(local.to_path_buf(), session.remote.clone()) {
            Ok(editor) => {
                let editor = cx.new(|_| editor);
                self.is_editor_new = true;
                self.set_editor(editor, cx);
            }
            Err(message) => cx.emit(BrowserEvent::Error(message)),
        }
    }

    fn set_editor(&mut self, editor: Entity<FileEditor>, cx: &mut Context<Self>) {
        let events = cx.subscribe(&editor, |this, editor, event, cx| match event {
            FileEditorEvent::Saved => {
                let local = editor.read(cx).local().to_path_buf();
                this.on_file_changed(local, cx);
            }
            FileEditorEvent::RootWanted => {
                this.is_root_save_asked = true;
                cx.emit(BrowserEvent::OpenAsRootRequested);
            }
            FileEditorEvent::Left { next } => {
                this.close_editor(cx);
                if let Some(next) = next {
                    this.show_in_editor(next, cx);
                }
            }
        });
        self.editor = Some((editor, events));
        self.refresh_editor_state(cx);
        cx.notify();
    }

    /// Drop the editor and whatever was not saved in it.
    pub fn close_editor(&mut self, cx: &mut Context<Self>) {
        if self.editor.take().is_none() {
            return;
        }
        self.is_root_save_asked = false;
        self.right.pane.update(cx, |pane, cx| pane.refocus(cx));
        cx.notify();
    }

    pub fn editor(&self) -> Option<&Entity<FileEditor>> {
        self.editor.as_ref().map(|(editor, _)| editor)
    }

    fn is_in_editor(&self, local: &std::path::Path, cx: &App) -> bool {
        self.editor()
            .is_some_and(|editor| editor.read(cx).local() == local)
    }

    /// Give up the editor to the browser that replaces this one.
    pub fn take_editor(&mut self) -> Option<Entity<FileEditor>> {
        self.editor.take().map(|(editor, _)| editor)
    }

    /// Show the editor of the replaced browser, after `adopt_open_files`.
    pub fn adopt_editor(&mut self, editor: Entity<FileEditor>, cx: &mut Context<Self>) {
        self.set_editor(editor, cx);
    }

    /// Keep unsaved text in the cache, for when nobody can be asked about it.
    pub fn rescue_editor(&self, cx: &mut App) {
        if let Some(editor) = self.editor() {
            editor.update(cx, |editor, cx| editor.rescue(cx));
        }
    }

    /// How the last save of the file in the editor went: `None` while it is
    /// sent, then whether the host has it.
    pub fn is_editor_file_sent(&self, cx: &App) -> Option<bool> {
        let Some(editor) = self.editor() else {
            return Some(true);
        };
        let local = editor.read(cx).local();
        let Some(session) = self.open_files.get(local) else {
            return Some(false);
        };
        if matches!(session.sync_state, SyncState::Uploading) {
            return None;
        }
        Some(!self.is_file_unsent(local))
    }

    fn is_file_unsent(&self, local: &std::path::Path) -> bool {
        self.open_files.get(local).is_none_or(|session| {
            is_unsent(
                &session.sync_state,
                local_mtime(local),
                session.last_synced_local_mtime,
            )
        })
    }

    /// Tell the editor how the upload of its file goes.
    fn refresh_editor_state(&self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        let local = editor.read(cx).local().to_path_buf();
        let sync = self
            .open_files
            .get(&local)
            .map_or(SyncState::Idle, |session| session.sync_state.clone());
        let is_unsent = self.is_file_unsent(&local);
        let is_root = self.is_root();
        editor.update(cx, |editor, cx| {
            editor.set_sync(sync, is_unsent, is_root, cx)
        });
    }

    /// The watcher saw a write to a tracked file.
    pub(crate) fn on_disk_change(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor().filter(|e| e.read(cx).local() == local) {
            // Its own save, which is on its way already.
            if editor.read(cx).knows_disk() {
                return;
            }
            editor.update(cx, |editor, cx| editor.read_disk_again(cx));
        }
        self.on_file_changed(local, cx);
    }
}

impl SftpBrowser {
    /// Whether the keys currently go to one of the file panes.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        if self
            .editor()
            .is_some_and(|e| e.read(cx).has_focus(window, cx))
        {
            return true;
        }
        let panes = self.pane_focus_handles(cx);
        panes.iter().any(|pane| pane.contains_focused(window, cx))
    }

    pub(crate) fn pane_focus_handles(&self, cx: &App) -> [FocusHandle; 2] {
        [self.left_focus_handle(cx), self.right.pane.focus_handle(cx)]
    }

    /// Keep the keys in the left half when what it shows was just replaced.
    fn move_left_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((old, _old_input)) = self.left_focus_before_change.take() else {
            return;
        };
        if !old.contains_focused(window, cx) {
            return;
        }
        match &self.peer_password_input {
            Some(input) => input.update(cx, |input, cx| input.focus(window, cx)),
            None => self.left_focus_handle(cx).focus(window, cx),
        }
    }

    fn ensure_peer_password_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_wanted = matches!(
            &self.peer,
            Some(PeerSlot {
                state: PeerSlotState::Failed {
                    is_password_rejected: true,
                    ..
                },
                ..
            })
        );
        if !is_wanted || self.peer_password_input.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(tr("New password"))
        });
        cx.subscribe(&input, |this, _input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.request_peer_retry(cx);
            }
        })
        .detach();
        self.peer_password_input = Some(input);
    }

    /// Ask for another try at the left server, with the password from the
    /// field if one was typed.
    fn request_peer_retry(&mut self, cx: &mut Context<Self>) {
        let password = self
            .peer_password_input
            .as_ref()
            .map(|input| Zeroizing::new(input.read(cx).value().to_string()))
            .filter(|password| !password.is_empty());
        cx.emit(BrowserEvent::PeerRetryRequested { password });
    }

    /// Bring the keys to the remote file list, the pane a session is about.
    pub fn focus_files(&self, window: &mut Window, cx: &mut App) {
        // It covers the file lists.
        if let Some(editor) = self.editor() {
            editor.update(cx, |editor, cx| editor.focus(window, cx));
            return;
        }
        self.right.pane.focus_handle(cx).focus(window, cx);
    }

    /// Bring the keys to the left half, whatever it shows. With the keys
    /// there, they follow a change of its source (see `move_left_focus`).
    pub fn focus_left(&self, window: &mut Window, cx: &mut App) {
        if self.editor().is_some() {
            self.focus_files(window, cx);
            return;
        }
        self.left_focus_handle(cx).focus(window, cx);
    }

    /// Tab in a file list or on the placeholder: move the keys to the other
    /// half.
    fn on_switch_pane(&mut self, _: &SwitchPane, window: &mut Window, cx: &mut Context<Self>) {
        // A hidden half cannot take the keys.
        if !Preferences::is_second_pane_shown(cx) {
            return;
        }
        let left = self.left_focus_handle(cx);
        let target = if left.contains_focused(window, cx) {
            self.right.pane.focus_handle(cx)
        } else {
            left
        };
        target.focus(window, cx);
    }

    /// Keys of the placeholder while it holds them itself: Enter is its main
    /// button, Escape goes back to this computer.
    fn on_placeholder_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The password field reads its own keys.
        if event.is_held || !self.focus_handle.is_focused(window) {
            return;
        }
        let is_failed = matches!(
            &self.peer,
            Some(PeerSlot {
                state: PeerSlotState::Failed { .. },
                ..
            })
        );
        match pane_command(&event.keystroke.key, &event.keystroke.modifiers) {
            Some(PaneCommand::Open) if is_failed => self.request_peer_retry(cx),
            Some(PaneCommand::Cancel) => cx.emit(BrowserEvent::UseLocalRequested),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for SftpBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_peer_password_input(window, cx);
        self.move_left_focus(window, cx);
        if let Some(editor) = self.editor().cloned() {
            if std::mem::take(&mut self.is_editor_new)
                && (self.has_focus(window, cx) || window.focused(cx).is_none())
            {
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
            // In place of the panes, so that no key reaches a hidden list.
            return div().size_full().child(editor);
        }
        let root = div()
            .size_full()
            .flex()
            .overflow_hidden()
            .on_action(cx.listener(Self::on_switch_pane));
        if !Preferences::is_second_pane_shown(cx) {
            return root.child(self.right.pane.clone());
        }

        let left: AnyElement = match self.left_pane() {
            Some(pane) => pane.clone().into_any_element(),
            None => self.render_peer_placeholder(cx),
        };
        // Next to the terminal the panes are narrow, so they go one above
        // the other.
        let is_stacked = Preferences::terminal_position(cx) == TerminalPosition::Beside;
        let seam = rems_from_px(theme::border_width());
        let divider = div().flex_none().bg(theme::seam());
        let (root, divider) = if is_stacked {
            (root.flex_col(), divider.h(seam).w_full())
        } else {
            (root.flex_row(), divider.w(seam).h_full())
        };
        root.child(left)
            .child(divider)
            .child(self.right.pane.clone())
    }
}

impl SftpBrowser {
    /// What the left half shows while its server is not ready: the pane
    /// header with the source pill, then the state and what to do about it.
    fn render_peer_placeholder(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(slot) = &self.peer else {
            return div().flex_1().into_any_element();
        };
        let theme = cx.theme();
        let name = slot.connection.display_name().to_string();
        let muted = crate::theme::muted_gray();

        let pick_source: SourcePillClick = Box::new(cx.listener(|_, _, _, cx| {
            cx.emit(BrowserEvent::LeftSourcePickerRequested);
        }));
        let header = h_flex()
            .h(rems_from_px(36.))
            .flex_none()
            .pl(rems_from_px(14.))
            .pr(rems_from_px(10.))
            .items_center()
            .child(source_pill(
                source_icon(PaneKind::Peer),
                name.clone().into(),
                false,
                Some(pick_source),
                cx,
            ));

        let use_local = Button::new("peer-use-local")
            .ghost()
            .small()
            .h(controls::button_height())
            .child(tr("Use local"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(BrowserEvent::UseLocalRequested)));

        let body = v_flex()
            .flex_1()
            .px(rems_from_px(16.))
            .gap_2()
            .items_center()
            .justify_center();
        let body = match &slot.state {
            PeerSlotState::Failed {
                was_connected,
                message,
                ..
            } => body
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .text_size(rems_from_px(13.))
                        .text_color(theme.danger)
                        .child(peer_failure_title(*was_connected, &name)),
                )
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .text_size(rems_from_px(13.))
                        .text_color(muted)
                        .child(capitalize_first(&tr_error(message))),
                )
                .when_some(self.peer_password_input.as_ref(), |body, input| {
                    body.child(
                        div()
                            .w_full()
                            .max_w(rems_from_px(260.))
                            .child(controls::text_field(input)),
                    )
                })
                .child(
                    h_flex().gap_2().child(use_local).child(
                        controls::quiet_button(
                            "peer-retry",
                            if *was_connected {
                                tr("Reconnect")
                            } else {
                                tr("Retry")
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.request_peer_retry(cx))),
                    ),
                ),
            // `Ready` has a pane and never gets here.
            PeerSlotState::Connecting | PeerSlotState::Ready(_) => body
                .child(Spinner::new().color(muted))
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .text_size(rems_from_px(13.))
                        .text_color(muted)
                        .child(trf!("Connecting to {name}\u{2026}", name = name)),
                )
                .child(use_local),
        };

        v_flex()
            .flex_1()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            // Tab leaves for the right pane, as it does in a file list.
            .key_context(KEY_CONTEXT)
            .on_key_down(cx.listener(Self::on_placeholder_key))
            .child(header)
            .child(body)
            .into_any_element()
    }
}

/// Read for the pane's preview and show the result there. The task is kept
/// by the preview, so closing it or moving on cancels the read.
fn load_preview(
    pane: &Entity<FilePane>,
    is_after_move: bool,
    read: impl std::future::Future<Output = anyhow::Result<FileHead>> + 'static,
    cx: &mut App,
) {
    let Some(preview) = pane.read(cx).preview.clone() else {
        return;
    };
    let weak_preview = preview.downgrade();
    let task = cx.spawn(async move |cx| {
        if is_after_move {
            cx.background_executor().timer(PREVIEW_MOVE_DELAY).await;
        }
        let result = read.await;
        weak_preview
            .update(cx, |preview, cx| preview.show(result, cx))
            .ok();
    });
    preview.update(cx, |preview, _| preview.set_load(task));
}

async fn read_local_head(path: String, limit: usize) -> anyhow::Result<FileHead> {
    use std::io::Read as _;

    let metadata = std::fs::metadata(&path)?;
    if !metadata.is_file() {
        anyhow::bail!("not a regular file");
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?
        .take(limit as u64)
        .read_to_end(&mut bytes)?;
    Ok(FileHead {
        bytes,
        size: metadata.len(),
    })
}

const LEFT_NOT_CONNECTED: &str = key!("The left pane is not connected.");
const SESSION_NOT_CONNECTED: &str = key!("This session is not connected.");
const NO_APP_FOR_FILE: &str = key!("No app is set for this file type");
/// Opening a file downloads it with no task row and no way to stop it.
const TOO_LARGE_TO_OPEN: &str = key!("Too large to open here. Download it instead.");

fn unsafe_name_message(name: &str) -> String {
    trf!(
        "Cannot download {name}: this name is not a valid file name on this computer.",
        name = name
    )
}

/// The last part of a remote path, as messages name the file.
fn remote_file_name(remote: &str) -> String {
    std::path::Path::new(remote)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| remote.to_string())
}

/// Where the host's version waits while it is compared with the local copy.
fn fresh_copy_path(local: &std::path::Path) -> PathBuf {
    local.with_file_name(format!(
        "{}.flint-new",
        local.file_name().unwrap_or_default().to_string_lossy()
    ))
}

enum HostCopy {
    /// The file on the host still has the known mtime.
    Unchanged,
    /// Downloaded. `same_as_local` is the mtime of a local copy with the same contents.
    Fetched {
        mtime: Option<u32>,
        same_as_local: Option<std::time::SystemTime>,
    },
}

/// Download `remote` to `fresh`, unless a stat shows that it did not change.
/// Never writes to `local`.
async fn fetch_host_copy(
    sftp: &SftpHandle,
    executor: &gpui::BackgroundExecutor,
    remote: &str,
    local: &std::path::Path,
    fresh: &std::path::Path,
    known_mtime: Option<u32>,
) -> anyhow::Result<HostCopy> {
    // Without a known mtime only the contents can tell.
    if known_mtime.is_some() {
        let current = sftp.stat_file(remote.to_string()).await?;
        if !is_remote_edited(known_mtime, current) {
            return Ok(HostCopy::Unchanged);
        }
    }
    let DownloadResult { mtime } = sftp
        .download_file(remote.to_string(), fresh.to_path_buf())
        .await?;
    let (local, fresh) = (local.to_path_buf(), fresh.to_path_buf());
    let same_as_local = executor
        .spawn(async move {
            // A file from the server is from the internet: macOS and Windows then ask
            // before running it, as they would for a browser download.
            crate::update::mark_as_downloaded(&fresh);
            // Read first: a save during the comparison then shows as a new mtime.
            let compared = local_mtime(&local);
            if compared.is_none() || !has_same_contents(&local, &fresh)? {
                return Ok::<_, std::io::Error>(None);
            }
            Ok(compared)
        })
        .await?;
    Ok(HostCopy::Fetched {
        mtime,
        same_as_local,
    })
}

fn has_same_contents(a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    Ok(std::fs::read(a)? == std::fs::read(b)?)
}

#[derive(Debug, PartialEq)]
enum ReopenStep {
    OpenLocal,
    /// Put the host's version in place of the local copy and open it.
    Replace,
    Ask,
}

/// What to do once the host's version is here. `is_disposable`: the local
/// copy holds no edits, or the user gave them up.
fn reopen_step(has_local: bool, is_same: bool, is_disposable: bool) -> ReopenStep {
    if !has_local {
        return ReopenStep::Replace;
    }
    if is_same {
        return ReopenStep::OpenLocal;
    }
    if is_disposable {
        return ReopenStep::Replace;
    }
    ReopenStep::Ask
}

fn not_listed_message(server: &str) -> String {
    trf!(
        "{server} has not listed a folder yet. Try again when its pane shows one.",
        server = server
    )
}

/// True when the server on `side` is where a transfer reads or writes.
fn is_end_of_transfer(side: Side, from: Endpoint, to: Endpoint) -> bool {
    [from, to].contains(&Endpoint::Server(side))
}

/// Why the transfers of a left server that left the pane failed.
fn left_server_gone_reason(is_lost: bool, name: &str) -> String {
    if is_lost {
        return trf!("Connection to {name} lost", name = name);
    }
    trf!("{name} was closed in the left pane", name = name)
}

/// The verb of a pane's transfer toward the other pane, and the server it
/// goes to. `other_server` is the server in the other pane when both panes
/// show one.
fn transfer_wording(kind: PaneKind, other_server: Option<&str>) -> (&'static str, Option<String>) {
    match (kind, other_server) {
        (PaneKind::Local, _) => ("Upload", None),
        (PaneKind::Session, None) => ("Download", None),
        (PaneKind::Session | PaneKind::Peer, other) => ("Copy", other.map(str::to_string)),
    }
}

/// Both ends of a copy between two servers, as the tasks list names it.
fn copy_route(from: &str, to: &str) -> String {
    trf!("from {from} to {to}", from = from, to = to)
}

fn entry_facts(entry: &FileEntry) -> FileFacts {
    FileFacts {
        is_folder: entry.opens_as_folder(),
        size: entry.size,
        mtime: entry.mtime,
    }
}

fn peer_failure_title(was_connected: bool, name: &str) -> String {
    if was_connected {
        trf!("Connection to {name} lost", name = name)
    } else {
        trf!("Could not connect to {host}", host = name)
    }
}

/// Why the left pane cannot change its source while transfers use its server.
fn busy_message(running: usize, name: &str) -> String {
    trn!(
        running,
        "{count} transfer with {name} is still running. Stop it in the tasks list first.",
        "{count} transfers with {name} are still running. Stop them in the tasks list first.",
        name = name
    )
}

fn sftp_cache_path(connection_id: &str, remote: &std::path::Path) -> Result<PathBuf, &'static str> {
    flint_cache_path("sftp", connection_id, remote)
}

/// Where a remote file is staged for an outbound drag. Deliberately separate
/// from the edit cache: that one is written in place when a file is reloaded
/// from the server, and the drag resolver must never hand the OS a
/// half-written file.
fn dragout_path(connection_id: &str, remote: &std::path::Path) -> Result<PathBuf, &'static str> {
    flint_cache_path("dragout", connection_id, remote)
}

/// The temporary name a staging copy is written under before it is renamed
/// into place.
fn staging_part_path(staged: &std::path::Path) -> PathBuf {
    staged.with_file_name(format!(
        "{}.flint-part",
        staged.file_name().unwrap_or_default().to_string_lossy()
    ))
}

fn flint_cache_path(
    kind: &str,
    connection_id: &str,
    remote: &std::path::Path,
) -> Result<PathBuf, &'static str> {
    for component in remote.components() {
        match component {
            std::path::Component::ParentDir => return Err(key!("path contains '..' segment")),
            // On Windows a part such as `C:` would replace the path built below.
            std::path::Component::Normal(part)
                if !crate::ssh::is_single_local_component(&part.to_string_lossy()) =>
            {
                return Err(key!("path has a part this system reads as a path"));
            }
            _ => {}
        }
    }
    let base = flint_cache_root(kind, connection_id).ok_or(key!("no cache directory"))?;
    // Pushed part by part, not joined whole: the `\\?\` prefix below turns
    // off separator normalization on Windows, so a '/' left in the path
    // would be read as part of a file name (os error 123).
    let mut local = base;
    if let Some(parent) = remote.parent() {
        for component in parent.components() {
            if let std::path::Component::Normal(part) = component {
                local.push(part);
            }
        }
    }
    // A folder per remote path: on a case-insensitive disk `README` and
    // `readme` would otherwise share one local file.
    local.push(remote_path_tag(remote));
    if let Some(name) = remote.file_name() {
        local.push(name);
    }
    // Only a drive path takes the prefix as it is: a network share would
    // need `\\?\UNC\`, and is left alone.
    #[cfg(windows)]
    let is_drive_path = matches!(
        local.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_))
    );
    #[cfg(windows)]
    let local = if is_drive_path {
        PathBuf::from(format!("\\\\?\\{}", local.display()))
    } else {
        local
    };
    Ok(local)
}

/// A short hex tag that differs for remote paths that differ only in case.
fn remote_path_tag(remote: &std::path::Path) -> String {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(remote.as_os_str().as_encoded_bytes());
    digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The folder that holds one kind of cached files of one connection.
fn flint_cache_root(kind: &str, connection_id: &str) -> Option<PathBuf> {
    Some(
        dirs::cache_dir()?
            .join("Flint")
            .join(kind)
            .join(connection_id),
    )
}

/// Compares folders as paths, so a trailing slash does not matter.
/// The folders above `path`, nearest first, as far up as prefetching goes.
fn ancestors_to_prefetch(path: &str) -> Vec<&str> {
    std::path::Path::new(path)
        .ancestors()
        .skip(1)
        .take(PREFETCHED_ANCESTORS)
        .filter_map(|ancestor| ancestor.to_str())
        .filter(|ancestor| !ancestor.is_empty())
        .collect()
}

fn is_same_dir(a: &str, b: &str) -> bool {
    std::path::Path::new(a) == std::path::Path::new(b)
}

fn local_mtime(local: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(local)
        .and_then(|meta| meta.modified())
        .ok()
}

/// True unless a file with mtime `current` is unchanged since it was last
/// synced with the host. A file that cannot be read counts as changed.
fn has_unsaved_changes(
    current: Option<std::time::SystemTime>,
    last_synced: Option<std::time::SystemTime>,
) -> bool {
    current.is_none() || current != last_synced
}

fn paused(stopped: &HashMap<u64, LiveTransfer>) -> impl Iterator<Item = &LiveTransfer> {
    stopped.values().filter(|transfer| transfer.is_paused)
}

/// The ones that will still write to their target.
fn transfers_with_a_name<'a>(
    running: &'a HashMap<u64, LiveTransfer>,
    stopped: &'a HashMap<u64, LiveTransfer>,
) -> impl Iterator<Item = &'a LiveTransfer> {
    running.values().chain(paused(stopped))
}

/// A file read as root is written back by nobody else.
fn needs_root(is_root_file: bool, is_root: bool) -> bool {
    is_root_file && !is_root
}

fn needs_root_message(remote: &str) -> String {
    trf!(
        "{name} was opened as root. Open the pane as root again to save it on the host.",
        name = remote_file_name(remote)
    )
}

/// True when a file on this computer holds edits the host does not have.
fn is_unsent(
    state: &SyncState,
    current: Option<std::time::SystemTime>,
    last_synced: Option<std::time::SystemTime>,
) -> bool {
    let is_sync_open = matches!(
        state,
        SyncState::Uploading | SyncState::Conflict | SyncState::Error(_)
    );
    current.is_some() && (is_sync_open || has_unsaved_changes(current, last_synced))
}

/// True when the server's copy changed since it was downloaded, so the user
/// must pick reload or overwrite. A time that appears or goes away counts too.
fn is_remote_edited(saved_mtime: Option<u32>, current_mtime: Option<u32>) -> bool {
    current_mtime != saved_mtime
}

/// Remove the folders between `file` and `root` that are now empty, `root` too.
fn remove_empty_parents(file: &std::path::Path, root: &std::path::Path) {
    for dir in file
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
    {
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
    }
}

fn prune_dir_cache(cache: &mut HashMap<PathBuf, Vec<FileEntry>>, visited: &VecDeque<PathBuf>) {
    if cache.len() <= DIR_CACHE_MAX {
        return;
    }
    let kept: HashSet<&std::path::Path> = visited.iter().map(PathBuf::as_path).collect();
    cache.retain(|path, _| {
        path.parent().is_some_and(|parent| kept.contains(parent))
            || visited.iter().any(|dir| dir.starts_with(path))
    });
}

/// Names already used per target folder while one conflict answer is applied.
type TakenNames = HashMap<(Endpoint, PathBuf), HashSet<String>>;

/// The names that transfers still running write into folder `dir` at `to`.
fn running_target_names<'a>(
    transfers: impl Iterator<Item = &'a LiveTransfer>,
    to: Endpoint,
    dir: &str,
) -> HashSet<String> {
    transfers
        .filter(|t| t.to == to && is_same_dir(&t.target_dir, dir))
        .map(|t| t.name.clone())
        .collect()
}

/// Where a failed listing is reported.
#[derive(Debug, PartialEq)]
enum ListFailureReport {
    /// In the pane, with Retry: the user is waiting on this folder or is in it.
    InPane,
    StatusLine,
    Silent,
}

fn list_failure_report(
    pending: Option<&std::path::Path>,
    pane_path: &str,
    failed: &str,
    is_background: bool,
) -> ListFailureReport {
    if pending == Some(std::path::Path::new(failed)) {
        return ListFailureReport::InPane;
    }
    // Prefetches fail all the time on folders the user cannot read.
    if is_background {
        return ListFailureReport::Silent;
    }
    // While the user waits on another folder, the pane must keep loading.
    if pending.is_none() && is_same_dir(pane_path, failed) {
        return ListFailureReport::InPane;
    }
    ListFailureReport::StatusLine
}

#[derive(Clone, Copy)]
enum BatchAction {
    Copy,
    Move,
    Delete,
    SetMode,
}

/// Outcome of an operation over several entries. Every entry is tried, so the
/// error says how many were left and why the first one failed.
fn batch_result(action: BatchAction, total: usize, mut errors: Vec<String>) -> Result<(), String> {
    if errors.is_empty() {
        return Ok(());
    }
    let failed = errors.len();
    let first = tr_error(errors.swap_remove(0));
    if total == 1 {
        return Err(first);
    }
    let text = match action {
        BatchAction::Copy => key!("Could not copy {failed} of {total} items: {error}"),
        BatchAction::Move => key!("Could not move {failed} of {total} items: {error}"),
        BatchAction::Delete => key!("Could not delete {failed} of {total} items: {error}"),
        BatchAction::SetMode => {
            key!("Could not change permissions of {failed} of {total} items: {error}")
        }
    };
    Err(trf!(text, failed = failed, total = total, error = first))
}

/// Where each copied item lands in `dir`. A name that is taken there, by
/// the item itself or another, gets " copy" added.
fn paste_targets(
    items: &[EntryRef],
    dir: &str,
    is_taken: impl Fn(&str) -> bool,
) -> Vec<(EntryRef, String)> {
    let mut used: Vec<String> = Vec::new();
    items
        .iter()
        .filter_map(|item| {
            let name = item.path.rsplit(['/', '\\']).next()?;
            let is_free =
                |candidate: &str| !is_taken(candidate) && !used.iter().any(|u| u == candidate);
            let name = if is_free(name) {
                name.to_string()
            } else {
                duplicate_name(name, item.is_dir, |candidate| !is_free(candidate))
            };
            used.push(name.clone());
            Some((
                item.clone(),
                format!("{}/{name}", dir.trim_end_matches(['/', '\\'])),
            ))
        })
        .collect()
}

/// A file in the temp folder for a copy that passes through this computer.
fn scratch_file() -> PathBuf {
    std::env::temp_dir().join(format!("flint-copy-{}", uuid::Uuid::new_v4()))
}

fn copy_local_items(pairs: &[(EntryRef, String)]) -> Result<(), String> {
    let mut errors = Vec::new();
    for (item, to) in pairs {
        let to = std::path::Path::new(to);
        // Never over something that is there: the names were picked free.
        let result = if std::fs::symlink_metadata(to).is_ok() {
            Err(trf!("{path} already exists", path = to.display()))
        } else {
            copy_local_tree(std::path::Path::new(&item.path), to)
                .map_err(|e| format!("{}: {}", item.path, tr_error(&e)))
        };
        if let Err(e) = result {
            tracing::warn!(path = %item.path, e, "local copy failed");
            errors.push(e);
        }
    }
    batch_result(BatchAction::Copy, pairs.len(), errors)
}

fn copy_local_tree(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    if !std::fs::metadata(from)?.is_dir() {
        return std::fs::copy(from, to).map(drop);
    }
    std::fs::create_dir(to)?;
    for child in std::fs::read_dir(from)? {
        let child = child?;
        copy_local_tree(&child.path(), &to.join(child.file_name()))?;
    }
    Ok(())
}

/// A move never replaces: `rename` would silently overwrite a file there.
fn move_local_items(items: &[EntryRef], dir: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    for item in items {
        let Some(to) = move_destination(&item.path, dir) else {
            continue;
        };
        let result = if std::fs::symlink_metadata(&to).is_ok() {
            Err(trf!("{path} already exists", path = to))
        } else {
            std::fs::rename(&item.path, &to).map_err(|e| format!("{}: {}", item.path, tr_error(&e)))
        };
        if let Err(e) = result {
            tracing::warn!(path = %item.path, dir, e, "local move failed");
            errors.push(e);
        }
    }
    batch_result(BatchAction::Move, items.len(), errors)
}

/// Some servers' rename replaces an existing target, so a taken name is
/// refused first.
async fn move_remote_items(
    sftp: SftpHandle,
    items: Vec<EntryRef>,
    dir: String,
) -> anyhow::Result<()> {
    let total = items.len();
    let mut errors = Vec::new();
    for item in items {
        let Some(to) = move_destination(&item.path, &dir) else {
            continue;
        };
        let result = if sftp.stat_file(to.clone()).await.is_ok() {
            Err(trf!("{path} already exists", path = to))
        } else {
            sftp.rename(item.path.clone(), to)
                .await
                .map_err(|e| e.to_string())
        };
        if let Err(e) = result {
            tracing::warn!(path = %item.path, dir, e, "remote move failed");
            errors.push(e);
        }
    }
    batch_result(BatchAction::Move, total, errors).map_err(anyhow::Error::msg)
}

const MOVED_TO_TRASH: &str = if cfg!(windows) {
    key!("Moved to Recycle Bin")
} else {
    key!("Moved to Trash")
};

/// What the Trash refuses stays where it is.
fn delete_local_items(
    items: &[EntryRef],
    trash: impl Fn(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut errors = Vec::new();
    for item in items {
        let path = &item.path;
        if let Err(e) = trash(path) {
            tracing::warn!(path, e, "local delete failed");
            errors.push(format!("{path}: {e}"));
        }
    }
    batch_result(BatchAction::Delete, items.len(), errors)
}

/// Takes a link itself, not what it points to.
fn move_to_trash(path: &str) -> Result<(), String> {
    #[allow(unused_mut)]
    let mut context = trash::TrashContext::new();
    // The default asks Finder, which needs the user's permission.
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos as _};
        context.set_delete_method(DeleteMethod::NsFileManager);
    }
    context.delete(path).map_err(|e| match e {
        trash::Error::Unknown { description } | trash::Error::Os { description, .. } => {
            // On macOS the system's own words come after this.
            let reason = description.rsplit("`trashItemAtURL` failed: ").next();
            reason.unwrap_or_default().to_string()
        }
        other => other.to_string(),
    })
}

async fn delete_remote_items(sftp: SftpHandle, items: Vec<EntryRef>) -> anyhow::Result<()> {
    let total = items.len();
    let mut errors = Vec::new();
    for item in items {
        let result = if item.is_dir {
            sftp.remove_dir_recursive(item.path.clone()).await
        } else {
            sftp.remove_file(item.path.clone()).await
        };
        if let Err(e) = result {
            tracing::warn!(path = %item.path, ?e, "remote delete failed");
            errors.push(e.to_string());
        }
    }
    batch_result(BatchAction::Delete, total, errors).map_err(anyhow::Error::msg)
}

/// Kind, size and date of a local path, following a link; `None` if nothing
/// is there. A link that points nowhere still takes the name, so it counts
/// as a file.
fn local_facts(path: &std::path::Path) -> Option<FileFacts> {
    let meta = std::fs::metadata(path)
        .or_else(|_| std::fs::symlink_metadata(path))
        .ok()?;
    Some(FileFacts {
        is_folder: meta.is_dir(),
        size: meta.len(),
        mtime: modified_secs(&meta),
    })
}

fn modified_secs(meta: &std::fs::Metadata) -> u32 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

fn load_local_entries(path: &str) -> std::io::Result<Vec<crate::ssh::FileEntry>> {
    let mut entries: Vec<_> = std::fs::read_dir(path)?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = e.metadata().ok()?;
            // DirEntry::metadata does not follow symlinks, so a symlink-to-dir
            // classifies as Symlink (is_dir false), same as the remote side.
            // Where it points is recorded apart, for navigation and display.
            let ft = meta.file_type();
            let kind = if ft.is_dir() {
                crate::ssh::EntryKind::Folder
            } else if ft.is_symlink() {
                crate::ssh::EntryKind::Symlink
            } else if ft.is_file() {
                crate::ssh::EntryKind::File
            } else {
                crate::ssh::EntryKind::Other
            };
            let mut entry = crate::ssh::FileEntry {
                name,
                is_dir: meta.is_dir(),
                size: meta.len(),
                mtime: modified_secs(&meta),
                permissions: None,
                kind,
                link_target: None,
                is_link_to_dir: false,
                is_link_broken: false,
            };
            if ft.is_symlink() {
                let target = std::fs::read_link(e.path())
                    .ok()
                    .map(|target| target.to_string_lossy().into_owned());
                // fs::metadata follows the link; a broken one or a loop is an error.
                let stat = std::fs::metadata(e.path())
                    .ok()
                    .map(|m| crate::ssh::LinkTargetStat {
                        is_dir: m.is_dir(),
                        size: Some(m.len()),
                        mtime: Some(modified_secs(&m)),
                    });
                entry.set_link_target(target, stat);
            }
            Some(entry)
        })
        .collect();

    crate::ssh::sort_listing(&mut entries);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_transfer(from: Endpoint, to: Endpoint) -> LiveTransfer {
        LiveTransfer {
            kind: TransferKind::Upload,
            from,
            to,
            source_path: "/home/a.txt".into(),
            servers: (None, None),
            target_dir: "/srv".into(),
            name: "a.txt".into(),
            cancel: CancelFlag::default(),
            checkpoint: TransferCheckpoint::default(),
            is_resumed: false,
            is_paused: false,
        }
    }

    #[test]
    fn keep_both_skips_names_of_running_and_paused_transfers() {
        let right = Endpoint::Server(Side::Right);
        let mut first = live_transfer(Endpoint::Local, right);
        first.name = "config (1).yml".into();
        let mut elsewhere = live_transfer(Endpoint::Local, right);
        elsewhere.target_dir = "/tmp".into();
        elsewhere.name = "config (3).yml".into();
        let mut paused = live_transfer(Endpoint::Local, right);
        paused.name = "config (2).yml".into();
        paused.is_paused = true;
        let mut failed = live_transfer(Endpoint::Local, right);
        failed.name = "config (3).yml".into();
        let running = HashMap::from([(1, first), (2, elsewhere)]);
        let stopped = HashMap::from([(3, paused), (4, failed)]);
        let taking = transfers_with_a_name(&running, &stopped);
        let taken = running_target_names(taking, right, "/srv/");
        let name = free_name("config.yml", false, |name| taken.contains(name));
        assert_eq!(name, "config (3).yml");
    }

    #[test]
    fn only_transfers_between_this_computer_and_the_host_outlive_the_app() {
        let (local, left, right) = (
            Endpoint::Local,
            Endpoint::Server(Side::Left),
            Endpoint::Server(Side::Right),
        );
        assert!(live_transfer(local, right).can_be_kept());
        assert!(live_transfer(right, local).can_be_kept());
        assert!(!live_transfer(left, right).can_be_kept());
        assert!(!live_transfer(right, left).can_be_kept());
        assert!(!live_transfer(local, left).can_be_kept());

        let canceled = live_transfer(local, right);
        canceled.cancel.store(true, Ordering::Relaxed);
        assert!(!canceled.can_be_kept());
    }

    #[test]
    fn a_full_dir_cache_keeps_visited_folders_their_children_and_parents() {
        let mut cache: HashMap<PathBuf, Vec<FileEntry>> = (0..DIR_CACHE_MAX)
            .map(|i| (PathBuf::from(format!("/old/{i}")), Vec::new()))
            .collect();
        let visited = VecDeque::from([PathBuf::from("/srv/app")]);
        prune_dir_cache(&mut cache, &visited);
        assert_eq!(cache.len(), DIR_CACHE_MAX, "under the bound nothing goes");

        for path in ["/srv/app", "/srv/app/logs", "/srv", "/"] {
            cache.insert(PathBuf::from(path), Vec::new());
        }
        prune_dir_cache(&mut cache, &visited);
        let mut kept: Vec<_> = cache
            .keys()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        kept.sort();
        assert_eq!(kept, ["/", "/srv", "/srv/app", "/srv/app/logs"]);
    }

    #[test]
    fn a_file_counts_as_unsaved_unless_its_mtime_is_the_synced_one() {
        let synced = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let later = synced + Duration::from_secs(1);
        assert!(!has_unsaved_changes(Some(synced), Some(synced)));
        assert!(has_unsaved_changes(Some(later), Some(synced)));
        assert!(has_unsaved_changes(Some(synced), None));
        assert!(has_unsaved_changes(None, Some(synced)));
    }

    #[test]
    fn a_file_is_unsent_while_the_host_lacks_its_edits() {
        let synced = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let later = synced + Duration::from_secs(1);
        let done = SyncState::Synced { at: later };
        // Untouched since it was downloaded or uploaded.
        assert!(!is_unsent(&SyncState::Idle, Some(synced), Some(synced)));
        assert!(!is_unsent(&done, Some(synced), Some(synced)));
        // Edited, or kept with "Open my copy".
        assert!(is_unsent(&SyncState::Idle, Some(later), Some(synced)));
        assert!(is_unsent(&SyncState::Idle, Some(synced), None));
        for state in [
            SyncState::Uploading,
            SyncState::Conflict,
            SyncState::Error("no".into()),
        ] {
            assert!(is_unsent(&state, Some(synced), Some(synced)));
            assert!(!is_unsent(&state, None, Some(synced)), "nothing is left");
        }
    }

    #[test]
    fn reopening_asks_only_when_edits_could_be_lost() {
        assert_eq!(reopen_step(false, false, false), ReopenStep::Replace);
        assert_eq!(reopen_step(true, true, false), ReopenStep::OpenLocal);
        assert_eq!(reopen_step(true, true, true), ReopenStep::OpenLocal);
        assert_eq!(reopen_step(true, false, true), ReopenStep::Replace);
        assert_eq!(reopen_step(true, false, false), ReopenStep::Ask);
    }

    #[test]
    fn copies_are_compared_by_contents() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("app.conf");
        let fresh = fresh_copy_path(&local);
        assert_ne!(fresh, staging_part_path(&local));
        std::fs::write(&local, "port=80").unwrap();
        std::fs::write(&fresh, "port=80").unwrap();
        assert!(has_same_contents(&local, &fresh).unwrap());
        std::fs::write(&fresh, "port=81").unwrap();
        assert!(!has_same_contents(&local, &fresh).unwrap());
        std::fs::remove_file(&fresh).unwrap();
        assert!(has_same_contents(&local, &fresh).is_err());
    }

    #[test]
    fn removing_a_cached_file_keeps_folders_that_hold_other_files() {
        let root = tempfile::tempdir().unwrap();
        let kept = root.path().join("srv/app/kept.txt");
        let gone = root.path().join("srv/app/sub/gone.txt");
        std::fs::create_dir_all(gone.parent().unwrap()).unwrap();
        std::fs::write(&kept, "edit").unwrap();
        std::fs::write(&gone, "").unwrap();

        std::fs::remove_file(&gone).unwrap();
        remove_empty_parents(&gone, root.path());
        assert!(!root.path().join("srv/app/sub").exists());
        assert!(kept.exists());

        std::fs::remove_file(&kept).unwrap();
        remove_empty_parents(&kept, root.path());
        assert!(!root.path().exists());
    }

    #[test]
    fn only_root_writes_back_what_root_read() {
        assert!(needs_root(true, false));
        assert!(!needs_root(true, true));
        assert!(!needs_root(false, true));
        assert!(!needs_root(false, false));
    }

    #[test]
    fn a_cancel_wins_over_a_pause() {
        let transfer = live_transfer(Endpoint::Local, Endpoint::Server(Side::Right));
        assert!(!transfer.is_pausing());
        transfer.checkpoint.request_pause();
        assert!(transfer.is_pausing());
        transfer.cancel.store(true, Ordering::Relaxed);
        assert!(!transfer.is_pausing());
    }

    #[test]
    fn a_transfer_uses_the_servers_at_its_two_ends() {
        let (left, right) = (Endpoint::Server(Side::Left), Endpoint::Server(Side::Right));

        // An upload to the left server does not touch the session's own.
        let upload = live_transfer(Endpoint::Local, left);
        assert!(upload.uses(Side::Left));
        assert!(!upload.uses(Side::Right));

        let download = live_transfer(right, Endpoint::Local);
        assert!(download.uses(Side::Right));
        assert!(!download.uses(Side::Left));

        let copy = live_transfer(left, right);
        assert!(copy.uses(Side::Left) && copy.uses(Side::Right));
    }

    #[test]
    fn a_pane_without_a_listing_names_its_server() {
        assert_eq!(
            not_listed_message("web-02"),
            "web-02 has not listed a folder yet. Try again when its pane shows one."
        );
    }

    #[test]
    fn a_closed_left_server_is_not_called_lost() {
        assert_eq!(
            left_server_gone_reason(true, "web-02"),
            "Connection to web-02 lost"
        );
        assert_eq!(
            left_server_gone_reason(false, "web-02"),
            "web-02 was closed in the left pane"
        );
    }

    #[test]
    fn failed_listing_the_user_waits_on_shows_in_pane() {
        let pending = std::path::Path::new("/root");
        for is_background in [false, true] {
            assert_eq!(
                list_failure_report(Some(pending), "/", "/root", is_background),
                ListFailureReport::InPane
            );
        }
    }

    #[test]
    fn the_folders_above_are_prefetched_nearest_first() {
        assert_eq!(
            ancestors_to_prefetch("/srv/app/releases"),
            ["/srv/app", "/srv", "/"]
        );
        assert!(ancestors_to_prefetch("/").is_empty());
        assert_eq!(
            ancestors_to_prefetch("/a/b/c/d/e/f/g/h/i/j").len(),
            PREFETCHED_ANCESTORS
        );
    }

    #[test]
    fn failed_prefetch_nobody_waits_on_is_silent() {
        assert_eq!(
            list_failure_report(None, "/", "/root", true),
            ListFailureReport::Silent
        );
        assert_eq!(
            list_failure_report(None, "/root", "/root", true),
            ListFailureReport::Silent
        );
        let pending = std::path::Path::new("/etc");
        assert_eq!(
            list_failure_report(Some(pending), "/", "/root", true),
            ListFailureReport::Silent
        );
    }

    #[test]
    fn failed_refresh_of_current_folder_shows_in_pane() {
        assert_eq!(
            list_failure_report(None, "/srv/", "/srv", false),
            ListFailureReport::InPane
        );
    }

    #[test]
    fn failed_listing_of_another_folder_goes_to_status_line() {
        assert_eq!(
            list_failure_report(None, "/", "/srv", false),
            ListFailureReport::StatusLine
        );
        // The user is waiting on /etc, so the pane must not stop loading.
        let pending = std::path::Path::new("/etc");
        assert_eq!(
            list_failure_report(Some(pending), "/srv", "/srv", false),
            ListFailureReport::StatusLine
        );
    }

    #[test]
    fn batch_result_counts_what_was_left() {
        assert_eq!(batch_result(BatchAction::Delete, 3, Vec::new()), Ok(()));
        // One entry: the plain error, with no count.
        assert_eq!(
            batch_result(BatchAction::Delete, 1, vec!["denied".into()]),
            Err("denied".into())
        );
        assert_eq!(
            batch_result(
                BatchAction::Delete,
                20,
                vec!["denied".into(), "busy".into()]
            ),
            Err("Could not delete 2 of 20 items: denied".into())
        );
    }

    #[test]
    fn local_delete_goes_on_past_what_the_trash_refuses() {
        let item = |path: &str| EntryRef {
            path: path.to_string(),
            is_dir: false,
        };
        // Not the real Trash: a test must leave nothing there.
        let trashed = std::cell::RefCell::new(Vec::new());
        let result = delete_local_items(&[item("/a"), item("/refused"), item("/b")], |path| {
            if path == "/refused" {
                return Err("no Trash on this volume".to_string());
            }
            trashed.borrow_mut().push(path.to_string());
            Ok(())
        });

        assert_eq!(
            result,
            Err("Could not delete 1 of 3 items: /refused: no Trash on this volume".into())
        );
        assert_eq!(trashed.into_inner(), ["/a", "/b"]);
    }

    #[test]
    fn transfer_wording_follows_what_the_other_pane_shows() {
        assert_eq!(transfer_wording(PaneKind::Local, None), ("Upload", None));
        assert_eq!(
            transfer_wording(PaneKind::Session, None),
            ("Download", None)
        );
        assert_eq!(
            transfer_wording(PaneKind::Session, Some("web-02")),
            ("Copy", Some("web-02".to_string()))
        );
        assert_eq!(
            transfer_wording(PaneKind::Peer, Some("web-01")),
            ("Copy", Some("web-01".to_string()))
        );
    }

    #[test]
    fn copy_route_names_the_source_first() {
        assert_eq!(copy_route("web-02", "web-01"), "from web-02 to web-01");
    }

    #[test]
    fn pasted_items_keep_free_names_and_never_collide() {
        let item = |path: &str| EntryRef {
            path: path.to_string(),
            is_dir: false,
        };
        let items = [
            item("/src/a.txt"),
            item("/here/b.txt"),
            item("/other/b.txt"),
        ];
        let taken = ["b.txt"];
        let targets: Vec<String> = paste_targets(&items, "/here/", |name| taken.contains(&name))
            .into_iter()
            .map(|(_, to)| to)
            .collect();
        assert_eq!(
            targets,
            ["/here/a.txt", "/here/b copy.txt", "/here/b copy 2.txt"]
        );
    }

    #[test]
    fn a_local_copy_takes_the_whole_folder_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("site");
        std::fs::create_dir_all(from.join("css")).unwrap();
        std::fs::write(from.join("css/main.css"), "body {}").unwrap();
        let to = dir.path().join("site copy");
        let pair = |to: &std::path::Path| {
            (
                EntryRef {
                    path: from.to_string_lossy().into_owned(),
                    is_dir: true,
                },
                to.to_string_lossy().into_owned(),
            )
        };
        copy_local_items(&[pair(&to)]).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("css/main.css")).unwrap(),
            "body {}"
        );
        assert!(copy_local_items(&[pair(&to)]).is_err());
    }

    #[test]
    fn copy_has_its_own_status() {
        assert_eq!(TransferKind::Copy.done_status(), "Copy complete");
    }

    #[test]
    fn transfer_source_is_named_after_its_last_part() {
        assert_eq!(
            Source::at(Endpoint::Local, "/home/me/a.txt")
                .name()
                .as_deref(),
            Some("a.txt")
        );
        let remote = Source::at(Endpoint::Server(Side::Left), "/srv/site");
        assert_eq!(remote.name().as_deref(), Some("site"));
        assert_eq!(remote.endpoint(), Endpoint::Server(Side::Left));
        assert!(Source::at(Endpoint::Server(Side::Right), "/srv/")
            .name()
            .is_none());
    }

    #[test]
    fn a_remote_file_is_named_after_its_last_part() {
        assert_eq!(remote_file_name("/srv/site/index.html"), "index.html");
        assert_eq!(remote_file_name("/"), "/");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_points_nowhere_still_takes_its_name() {
        let dir = std::env::temp_dir().join(format!("flint-dangling-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(dir.join("missing"), &link).unwrap();

        assert!(local_facts(&link).is_some_and(|facts| !facts.is_folder));
        assert!(local_facts(&dir.join("missing")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unreadable_local_folder_is_an_error_not_an_empty_list() {
        let missing = std::env::temp_dir().join(format!("flint-no-such-{}", std::process::id()));
        assert!(load_local_entries(&missing.to_string_lossy()).is_err());
    }

    #[test]
    fn peer_failure_title_tells_a_drop_from_a_failed_connect() {
        assert_eq!(
            peer_failure_title(false, "web-02"),
            "Could not connect to web-02"
        );
        assert_eq!(
            peer_failure_title(true, "web-02"),
            "Connection to web-02 lost"
        );
    }

    #[test]
    fn busy_message_counts_the_transfers() {
        assert_eq!(
            busy_message(1, "web-02"),
            "1 transfer with web-02 is still running. Stop it in the tasks list first."
        );
        assert_eq!(
            busy_message(2, "web-02"),
            "2 transfers with web-02 are still running. Stop them in the tasks list first."
        );
    }

    #[test]
    fn same_dir_ignores_trailing_slash() {
        assert!(is_same_dir("/srv/www/", "/srv/www"));
        assert!(!is_same_dir("/srv/www", "/srv"));
    }

    #[test]
    fn sftp_cache_path_rejects_dotdot() {
        assert!(sftp_cache_path("c", std::path::Path::new("/foo/../etc/passwd")).is_err());
        assert!(sftp_cache_path("c", std::path::Path::new("/../etc")).is_err());
        assert!(sftp_cache_path("c", std::path::Path::new("/a/b/../c")).is_err());
    }

    #[test]
    fn sftp_cache_path_accepts_normal_paths() {
        let result = sftp_cache_path("my-conn", std::path::Path::new("/home/user/file.txt"));
        assert!(result.is_ok());
        let p = result.unwrap();
        assert!(p.starts_with(flint_cache_root("sftp", "my-conn").unwrap()));
        assert!(p.ends_with("file.txt"));
        assert!(p
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .ends_with("my-conn/home/user"));
    }

    #[test]
    fn cache_paths_differ_by_case() {
        let upper = sftp_cache_path("c", std::path::Path::new("/srv/README")).unwrap();
        let lower = sftp_cache_path("c", std::path::Path::new("/srv/readme")).unwrap();
        let fold = |p: &std::path::Path| p.to_string_lossy().to_lowercase();
        assert_ne!(fold(&upper), fold(&lower));
        assert!(upper.ends_with("README"));
    }

    #[test]
    fn remote_edit_is_a_conflict() {
        assert!(!is_remote_edited(Some(100), Some(100)));
        assert!(is_remote_edited(Some(100), Some(200)));
        assert!(is_remote_edited(Some(100), None));
        assert!(is_remote_edited(None, Some(100)));
    }

    // Regression: a nested remote path must not leave literal '/' separators in
    // the local path. On Windows the `\\?\` verbatim prefix disables separator
    // normalization, so a surviving '/' produces os error 123 on open.
    #[test]
    fn sftp_cache_path_normalizes_separators() {
        let p = sftp_cache_path("conn", std::path::Path::new("/root/docker-compose.yml")).unwrap();
        #[cfg(windows)]
        {
            let s = p.to_string_lossy();
            assert!(!s.contains('/'), "path still contains '/': {s}");
            assert!(s.starts_with("\\\\?\\"), "missing verbatim prefix: {s}");
        }
        assert!(p.ends_with("docker-compose.yml"));
        assert!(p.parent().unwrap().parent().unwrap().ends_with("conn/root"));
    }
}
