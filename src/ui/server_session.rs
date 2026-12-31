use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::connection::{Connection, ForwardKind, ForwardSpec};
use crate::core_errors::tr_error;
use crate::file_associations::SharedFileAssociations;
use crate::i18n::tr;
use crate::preferences::{Preferences, TerminalPosition};
use crate::root_sftp::RootSftpError;
use crate::shell::ShellHandle;
use crate::ssh::{
    AuthCredential, AuthError, AuthPromptField, CancelFlag, ForwardState, SftpHandle,
    SshConnection, SshConnectionEvent, SshRoute, TransferOutcome,
};
use crate::terminal_folder::ShellFolder;
use crate::text_encoding::TextEncoding;
use crate::theme as flint_theme;
use crate::tmux::{session_name, TmuxPane};
use crate::ui::controls::{self, TrPlaceholder as _};
use crate::ui::peer_link::{Link, PeerLink};
use crate::ui::rems_from_px;
use crate::ui::server_panel::{ServerPanel, ServerPanelEvent};
use crate::ui::servers_view::list_backdrop;
use crate::ui::session_recording;
use crate::ui::sftp_browser::{
    BrowserEvent, PreservedFiles, ReopenedFile, RestorePaths, SftpBrowser, TransferKind,
};
use crate::ui::tasks_popover::TransferBatch;
use crate::ui::terminal_view::TerminalView;
use crate::ui::tmux_tabs::{self, OldScreen, TmuxSessions, TmuxTab};
use crate::ui::transfer_rate::TransferRate;
use crate::ui::VaultState;
use crate::ui::{bracket_ipv6, float_chrome, resize_edge, ResizeEdge};
use crate::x11_forward::LocalDisplay;
use crate::{key, trf, trn};
use flint_core::term_emulator::CommandExit;
use gpui::prelude::*;
use gpui::{
    div, px, AnyElement, App, AsyncApp, BackgroundExecutor, ClickEvent, ClipboardItem, Context,
    Div, DragMoveEvent, Entity, EventEmitter, FocusHandle, Focusable as _, KeyDownEvent,
    MouseButton, Pixels, Stateful, StyleRefinement, Task, WeakEntity, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{InputEvent, InputState},
    resizable::{h_resizable, resizable_panel, v_resizable, ResizableState},
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, FocusTrapElement as _, Icon, IconName, Sizable as _, StyledExt as _,
    WindowExt as _,
};
use zeroize::Zeroizing;

pub struct DisconnectedState {
    pub host: String,
    pub preserved: PreservedFiles,
    /// Why the last attempt failed, shown under the title.
    pub reason: String,
    is_transient: bool,
}

impl DisconnectedState {
    /// Reconnecting would take away the note about unsaved files. A session
    /// the user stopped must stay stopped, and one that was refused or needs
    /// a typed code would only fail again.
    fn is_reconnected_after_wake(&self) -> bool {
        self.preserved.count == 0 && self.is_transient
    }
}

/// Edited files the host does not have.
pub struct UnsentFiles {
    pub host: String,
    pub count: usize,
    /// The file itself, or the folder that holds all of them.
    pub path: PathBuf,
}

/// One tracked ad-hoc SFTP transfer (drag/drop or context-menu), listed in the
/// tasks popover.
pub struct TransferTask {
    pub id: u64,
    pub name: String,
    pub kind: TransferKind,
    /// The servers involved when the session's own does not say it all: both
    /// ends of a copy, or the left server of an upload or a download.
    pub route: Option<String>,
    /// False for a transfer that only uses the left server. It goes on when
    /// the session's own connection drops.
    uses_session: bool,
    pub done: u64,
    /// 0 until the worker stats the file (renders as indeterminate).
    pub total: u64,
    /// Waits for a free transfer slot; no bytes move yet.
    pub is_queued: bool,
    /// Stopped by the user, to go on later. Stays among the running ones.
    pub is_paused: bool,
    pub started: Instant,
    /// Recent progress ticks, for the live speed and the time left.
    pub rate: TransferRate,
    /// `Some` once finished; the task then lives in the history list.
    pub outcome: Option<TransferOutcome>,
    pub finished_at: Option<Instant>,
    /// Row expanded in the tasks popover to show transfer detail.
    pub expanded: bool,
    cancel: CancelFlag,
}

impl TransferTask {
    pub fn pct(&self) -> u32 {
        if self.total > 0 {
            ((self.done as f64 / self.total as f64) * 100.0).min(100.0) as u32
        } else {
            0
        }
    }

    pub fn request_cancel(&self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// One of the host's saved forwards plus how it is doing right now. The
/// session owns these, not the SSH thread: forwards die with the connection and
/// the wanted ones are started again on every reconnect.
#[derive(Clone)]
pub struct ForwardRuntime {
    pub spec: ForwardSpec,
    pub name: String,
    pub auto_start: bool,
    /// Started from the Tools tab: not in the vault, and gone once stopped.
    pub is_session_only: bool,
    pub state: ForwardState,
    /// Runs whenever the session is connected: `auto_start` until the user
    /// starts or stops it by hand. Never saved.
    pub is_wanted: bool,
    /// How many times a failed bind is still tried again.
    pub bind_tries_left: usize,
}

impl ForwardRuntime {
    pub fn is_bound(&self) -> bool {
        matches!(self.state, ForwardState::Bound { .. })
    }

    /// Take one of the tries left, if the bind failed and there is one.
    fn next_bind_retry(&mut self) -> Option<Duration> {
        if self.failure().is_none() || !self.is_wanted || self.bind_tries_left == 0 {
            return None;
        }
        let delay = REMOTE_BIND_RETRIES[REMOTE_BIND_RETRIES.len() - self.bind_tries_left];
        self.bind_tries_left -= 1;
        Some(Duration::from_secs(delay))
    }

    /// The reason it stopped, when it stopped by itself rather than on request.
    pub fn failure(&self) -> Option<&str> {
        match &self.state {
            ForwardState::Stopped { reason } => reason.as_deref(),
            ForwardState::Bound { .. } => None,
        }
    }
}

pub enum ServerSessionEvent {
    StatusChanged(String),
    /// See [`BrowserEvent::Progress`].
    Progress {
        text: String,
        is_task: bool,
    },
    /// Something the user asked for did not work. Stays on screen until dismissed.
    Failed(String),
    /// The shell is ready, on a first connect or a reconnect. `elapsed` is the
    /// time from the start of the connect, set only when it is worth showing
    /// (see [`shown_connect_time`]).
    Connected {
        elapsed: Option<Duration>,
    },
    ConflictDetected,
    /// The browser holds a transfer whose target name is taken.
    TransferConflict,
    PickerRequested {
        extension: String,
        local: PathBuf,
    },
    CloseRequested,
    /// User asked to re-establish a permanently-dropped connection.
    ReconnectRequested,
    /// The session gave up connecting, or started trying again. AppView
    /// refreshes the host indicators from the session's state.
    ConnectionStateChanged,
    /// The session printed something while another one was in front, or the result of a
    /// command there is news no more.
    UnseenOutput,
    LongCommandEnded {
        terminal: Entity<TerminalView>,
        exit: CommandExit,
        duration: Duration,
    },
    MarksSetupRequested,
    /// User asked to edit a host from the "could not connect" card. On a
    /// jumped session that can be the bastion that failed, not the tab's host.
    EditRequested {
        entry_id: String,
    },
    /// A password typed on the "could not connect" card got the session in and
    /// the user asked to keep it. Store it on `entry_id`'s entry.
    PasswordAccepted {
        entry_id: String,
        password: Zeroizing<String>,
    },
    /// Remote OS auto-detected after connect (e.g. "Ubuntu 22.04").
    OsDetected(String),
    /// Sudo wants a password for the files as root, and none is saved that may
    /// be used, or `error` says what was wrong with the last one.
    SudoPasswordNeeded {
        error: Option<String>,
    },
    /// The user leaves root, and these edited files could not be saved on the host.
    LeaveRootQuestion {
        failed: Vec<String>,
    },
    /// Run this vault snippet in the session's terminal.
    RunSnippet(uuid::Uuid),
    /// The user (or `~/.ssh/known_hosts`) trusted this host key fingerprint.
    /// Persist it on `entry_id`'s entry so future connects verify silently.
    /// On a jumped host that is often a bastion, never the target.
    HostKeyAccepted {
        entry_id: String,
        fingerprint: String,
    },
    /// The user wants to choose what the left file pane shows: this computer
    /// or another saved server.
    LeftSourcePickerRequested,
    /// The SFTP browser navigated to new folders. Persist them on the entry so
    /// a restart or reconnect reopens them.
    PathsChanged {
        local: String,
        remote: String,
    },
    /// A transfer ended. AppView turns this into a system notification when the
    /// user is looking at another app.
    TransferFinished {
        name: String,
        kind: TransferKind,
        route: Option<String>,
        outcome: TransferOutcome,
    },
    /// The last running transfer ended. AppView shows one toast for the run.
    TransferBatchFinished(TransferBatch),
}

/// The machine an event came from, resolved against the live route. Prompts
/// and failures must name it rather than the tab's host: on a jumped session
/// the machine that spoke is often a bastion.
pub(crate) struct HopIdentity {
    /// Display label, falling back to the address when the label is empty.
    pub(crate) name: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    pub(crate) is_jump: bool,
}

impl HopIdentity {
    /// The name the user gave it, and the address with the port.
    pub(crate) fn name_and_address(&self) -> String {
        let address = format!("{}:{}", bracket_ipv6(&self.host), self.port);
        if self.is_jump {
            trf!(
                "jump host {name} ({host})",
                name = self.name,
                host = address
            )
        } else if self.name == self.host {
            address
        } else {
            format!("{} ({address})", self.name)
        }
    }
}

/// A host-key decision waiting on the user. The SSH handshake is parked until
/// `reply` is answered (see [`crate::ssh::HostKeyPrompt`]).
pub struct HostKeyPromptState {
    /// Vault entry of the hop presenting the key, not always the target.
    pub entry_id: String,
    pub key_type: String,
    pub fingerprint: String,
    /// `Some` = the key CHANGED relative to what was trusted before (possible
    /// man-in-the-middle); `None` = first contact with this host.
    pub stored_fingerprint: Option<String>,
    /// The card's own focus. Set once it has the keys, so each question starts
    /// with no button chosen.
    card_focus: Option<FocusHandle>,
    reply: tokio::sync::oneshot::Sender<bool>,
}

impl HostKeyPromptState {
    pub(crate) fn answer(self, is_accepted: bool) {
        // The connection may be gone by now.
        let _ = self.reply.send(is_accepted);
    }

    /// Give the keys to the card, once.
    pub(crate) fn focus_card(&mut self, window: &mut Window, cx: &mut App) {
        if self.card_focus.is_none() {
            let card = cx.focus_handle();
            card.focus(window, cx);
            self.card_focus = Some(card);
        }
    }

    pub(crate) fn new(prompt: crate::ssh::HostKeyPrompt) -> Self {
        Self {
            entry_id: prompt.entry_id,
            key_type: prompt.key_type,
            fingerprint: prompt.fingerprint,
            stored_fingerprint: prompt.stored_fingerprint,
            card_focus: None,
            reply: prompt.reply,
        }
    }
}

/// A keyboard-interactive challenge (2FA code, PAM prompt) waiting on the
/// user. Authentication is parked until `reply` is answered (see
/// [`crate::ssh::AuthPrompt`]).
pub struct AuthPromptState {
    /// Vault entry of the hop asking, not always the target.
    pub entry_id: String,
    pub name: String,
    pub instructions: String,
    pub fields: Vec<AuthPromptField>,
    /// One input per field. Created lazily on the first render that shows the
    /// prompt: the connection event pump has no `Window` to create them with.
    inputs: Vec<Entity<InputState>>,
    reply: tokio::sync::oneshot::Sender<Option<Vec<Zeroizing<String>>>>,
}

impl AuthPromptState {
    /// The prompt arrives on a connection event pump, which has no `Window`,
    /// so the first render that shows it makes its inputs. Returns them once.
    pub(crate) fn make_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Entity<InputState>> {
        if !self.inputs.is_empty() {
            return Vec::new();
        }
        self.inputs = self
            .fields
            .iter()
            .map(|field| cx.new(|cx| InputState::new(window, cx).masked(!field.echo)))
            .collect();
        if let Some(first) = self.inputs.first() {
            first.update(cx, |state, cx| state.focus(window, cx));
        }
        self.inputs.clone()
    }

    pub(crate) fn answer(self, is_submitted: bool, cx: &App) {
        let answers = is_submitted.then(|| {
            self.inputs
                .iter()
                .map(|input| Zeroizing::new(input.read(cx).value().to_string()))
                .collect()
        });
        // The connection may be gone by now.
        let _ = self.reply.send(answers);
    }

    pub(crate) fn new(prompt: crate::ssh::AuthPrompt) -> Self {
        Self {
            entry_id: prompt.entry_id,
            name: prompt.name,
            instructions: prompt.instructions,
            fields: prompt.fields,
            inputs: Vec::new(),
            reply: prompt.reply,
        }
    }
}

// dash exits when `.` cannot open the file, so check it first to keep the fallback.
const OS_SCRIPT: &str = "[ -r /etc/os-release ] && . /etc/os-release && \
    printf '%s %s' \"$NAME\" \"$VERSION_ID\" || uname -sr";

/// Best-effort remote OS probe: parse `/etc/os-release`, fall back to `uname`.
/// Returns a short label like "Ubuntu 22.04" or `None` on failure/empty.
async fn detect_os(conn: &SshConnection, executor: &BackgroundExecutor) -> Option<String> {
    let command = crate::server_stats::command_for(OS_SCRIPT);
    let output = run_command(conn, command, PROBE_TIMEOUT, executor).await?;
    let label = output.trim().to_string();
    if label.is_empty() {
        None
    } else {
        Some(label)
    }
}

/// Fetch the server's shell history (bash/zsh/fish) over an exec channel to back
/// the terminal's command-suggestion popup. Best-effort: returns empty on any
/// failure. See [`crate::ui::terminal_suggestions::parse_history`].
async fn fetch_shell_history(conn: &SshConnection, executor: &BackgroundExecutor) -> Vec<String> {
    // Read only the active shell's history. Every shell's file together would
    // bring in stale commands (an old ~/.bash_history under a zsh user) and mix
    // up recency, since each file is newest-last on its own.
    // Only the end of the file is sent back: a history can be many megabytes, and
    // a fish entry takes several lines, so the cut is well above the 5000
    // commands that are kept.
    let script = "case \"$SHELL\" in \
        *zsh) cat \"$HOME/.zsh_history\";; \
        *bash) cat \"$HOME/.bash_history\";; \
        *fish) cat \"$HOME/.local/share/fish/fish_history\";; \
        *) cat \"$HOME/.bash_history\" \"$HOME/.zsh_history\" \
            \"$HOME/.local/share/fish/fish_history\";; \
        esac 2>/dev/null | tail -n 20000";
    let command = crate::server_stats::command_for(script);
    let Some(output) = run_command(conn, command, PROBE_TIMEOUT, executor).await else {
        return Vec::new();
    };
    crate::ui::terminal_suggestions::parse_history(&output)
}

/// Run `command` on the host and collect what it prints. `None` when no
/// channel could be opened or the command did not finish within `timeout`.
pub(crate) async fn run_command(
    conn: &SshConnection,
    command: String,
    timeout: Duration,
    executor: &BackgroundExecutor,
) -> Option<String> {
    let reading = async {
        let exec = conn.open_exec(command).await.ok()?;
        let output = exec.subscribe();
        let mut bytes = Vec::new();
        // Drain until the exec channel closes, which happens when the command exits.
        while let Ok(chunk) = output.recv().await {
            bytes.extend_from_slice(&chunk);
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    finish_within(reading, executor.timer(timeout))
        .await
        .flatten()
}

/// The result of `work`, or `None` when `limit` ends first.
async fn finish_within<T>(
    work: impl std::future::Future<Output = T>,
    limit: impl std::future::Future,
) -> Option<T> {
    match futures::future::select(Box::pin(work), Box::pin(limit)).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}

/// Whether the server answers in time. Any answer, also a refused channel,
/// means it is alive.
pub(crate) async fn is_alive_after_wake(conn: &SshConnection, cx: &AsyncApp) -> bool {
    let limit = cx.background_executor().timer(WAKE_PROBE_TIMEOUT);
    finish_within(conn.open_exec("true".to_string()), limit)
        .await
        .is_some()
}

/// What opening the session's SFTP channels gave: the browser's channel, the
/// prefetch one when the server allowed it, and the home folder.
type SessionSftp = Result<(SftpHandle, Option<SftpHandle>, String), String>;

async fn open_session_sftp(conn: &SshConnection) -> SessionSftp {
    let (primary, prefetch) = futures::join!(conn.open_sftp(), conn.open_sftp());
    let (primary, home_dir) =
        primary.map_err(|e| trf!("Could not open SFTP: {error}", error = tr_error(&e)))?;
    let prefetch = match prefetch {
        Ok((handle, _)) => Some(handle),
        Err(e) => {
            tracing::warn!(
                target: "flint::sftp",
                "prefetch channel open failed, prefetch disabled: {}",
                e
            );
            None
        }
    };
    Ok((primary, prefetch, home_dir))
}

/// Open the shells for the extra terminal tabs after a reconnect, each in its tmux
/// session if it has one. A server that refuses one (its `MaxSessions` limit) leaves the
/// session with fewer tabs.
async fn open_extra_shells(
    conn: &SshConnection,
    wanted: &[Option<usize>],
    mut screens: impl Iterator<Item = OldScreen>,
    session: &WeakEntity<ServerSession>,
    cx: &mut AsyncApp,
) -> Vec<(ShellHandle, Option<TmuxTab>)> {
    let mut shells = Vec::with_capacity(wanted.len());
    for number in wanted {
        let log = session_recording::start(session, cx);
        match tmux_tabs::open_shell_after(conn, screens.next(), *number, log).await {
            Ok(opened) => shells.push(opened),
            Err(error) => {
                tracing::warn!(
                    target: "flint::ssh",
                    %error,
                    reopened = shells.len(),
                    wanted = wanted.len(),
                    "could not reopen every extra terminal",
                );
                break;
            }
        }
    }
    shells
}

/// Why a connection ended, kept so the tab can say so.
pub(crate) struct ConnectFailure {
    /// Vault entry of the hop that failed, not always the target.
    pub(crate) entry_id: String,
    pub(crate) message: String,
    /// The hop turned down its stored password, so the card asks for a new one.
    pub(crate) is_password_rejected: bool,
    /// Trying the same route again can work (network blip, server still
    /// booting). A rejected password or key is not transient.
    pub(crate) is_transient: bool,
}

/// How the active connection ended, telling the reconnect loop what to do next.
enum SessionOutcome {
    /// The connection is over.
    Ended(ConnectFailure),
    /// The session entity is gone. Stop.
    Gone,
}

pub(crate) const CONNECTION_CLOSED: &str = key!("The host closed the connection.");
const STOPPED_BY_USER: &str = key!("You stopped reconnecting.");

pub(crate) fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The text for a failed connect. It names the machine that refused: on a
/// jumped host the failure is often the bastion's, not the target's.
pub(crate) fn failure_message(error: &AuthError, hop: &HopIdentity) -> String {
    let reason = match error {
        // Shown under a title that already says the connection failed.
        AuthError::ConnectionFailed(detail) => capitalize_first(detail),
        AuthError::WrongPassword => {
            format!("Password rejected for {}@{}", hop.username, hop.host)
        }
        other => capitalize_first(&other.to_string()),
    };
    if hop.is_jump {
        format!("Jump host {}: {reason}", hop.name)
    } else {
        reason
    }
}

/// The path to open for what a shell told, or why there is none.
fn terminal_folder_path(
    folder: ShellFolder,
    username: &str,
    home: Option<&str>,
) -> Result<String, String> {
    match folder {
        ShellFolder::Path(path) => Ok(path),
        ShellFolder::InHome { user, rest } if user == username => match home {
            Some(home) => Ok(format!("{}{rest}", home.trim_end_matches('/'))),
            None => Err(tr("The home folder on this host is not known yet").to_string()),
        }
        .map(|path| {
            if path.is_empty() {
                "/".to_string()
            } else {
                path
            }
        }),
        ShellFolder::InHome { user, .. } => Err(trf!(
            "The terminal is in the home folder of {user}, and only the shell knows where that is",
            user = user
        )),
        ShellFolder::OtherHost(host) => Err(trf!(
            "The terminal is on another host now: {host}",
            host = host
        )),
        ShellFolder::Unknown => Err(tr("The shell has not told its folder").to_string()),
    }
}

fn tmux_folder(pane: Option<TmuxPane>) -> Result<String, String> {
    match pane {
        None => Err(tr("tmux has not told the terminal's folder").to_string()),
        Some(pane) if pane.is_on_other_host => {
            Err(tr("The terminal is on another host now").to_string())
        }
        Some(pane) => Ok(pane.folder),
    }
}

/// Why `cd` must not be typed into a terminal: its keys would not reach a shell of this host.
/// `pane` is what tmux tells when the terminal is inside it.
fn cd_refusal(
    folder: &ShellFolder,
    pane: Option<&TmuxPane>,
    is_alt_screen: bool,
) -> Option<String> {
    // tmux itself is on the alternate screen, and a shell in it tells its folder only to tmux.
    if pane.map_or(is_alt_screen, |pane| pane.is_busy) {
        return Some(tr("Terminal is busy with a full-screen program").to_string());
    }
    match (pane, folder) {
        (Some(pane), _) if pane.is_on_other_host => {
            Some(tr("The terminal is on another host now").to_string())
        }
        (None, ShellFolder::OtherHost(host)) => Some(trf!(
            "The terminal is on another host now: {host}",
            host = host
        )),
        _ => None,
    }
}

/// What a script typed into a terminal would land in instead of a shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnippetObstacle {
    PasswordPrompt,
    /// Or a tmux or screen the user started by hand, which looks the same from here.
    FullScreenProgram,
}

/// `is_pane_busy` is what tmux tells when the terminal is inside it.
fn snippet_obstacle(
    is_pane_busy: Option<bool>,
    is_alt_screen: bool,
    is_asking_password: bool,
) -> Option<SnippetObstacle> {
    if is_asking_password {
        return Some(SnippetObstacle::PasswordPrompt);
    }
    is_pane_busy
        .unwrap_or(is_alt_screen)
        .then_some(SnippetObstacle::FullScreenProgram)
}

const TMUX_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// Not `tmux_pane`: that one has no answer while another user's program runs, as after `sudo -i`.
async fn is_tmux_pane_busy(connection: &SshConnection, session: &str) -> Option<bool> {
    let script = format!(
        "tmux display-message -p -t {} '#{{alternate_on}}#{{pane_in_mode}}'",
        crate::shell::shell_quote(&format!("={session}:"))
    );
    let answer = connection
        .run_script(&script, None, TMUX_ANSWER_TIMEOUT)
        .await;
    let output = answer.ok()?.stdout;
    let answer = output.trim();
    (!answer.is_empty()).then(|| answer != "00")
}

/// What a low-level connect error means and what to do about it. `address` is
/// `None` when it is not sure which machine failed.
fn explain_connect_error(message: &str, address: Option<(&str, u16)>) -> Option<String> {
    let text = message.to_lowercase();
    let says = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
    // Windows words these in the system's language, so its codes count too.
    let has_code = |codes: &[u32]| {
        codes
            .iter()
            .any(|code| text.contains(&format!("(os error {code})")))
    };
    // The host did answer; these say enough on their own.
    if says(&["ssh agent", "authentication timed out"]) {
        return None;
    }

    if says(&[
        "failed to lookup address",
        "name or service not known",
        "nodename nor servname",
        "name resolution",
        "no such host",
    ]) || has_code(&[11001, 11002, 11004])
    {
        return Some(match address {
            Some((host, _)) => trf!(
                "The host name {host} was not found. Check the spelling and your network or VPN.",
                host = host
            ),
            None => tr("The host name was not found. Check the spelling and your network or VPN.")
                .to_string(),
        });
    }
    if says(&["connection refused"]) || has_code(&[61, 111, 10061]) {
        return Some(match address {
            Some((host, port)) => trf!(
                "{host} refused the connection on port {port}. Check the port and that SSH is running there.",
                host = host,
                port = port
            ),
            None => tr("The other side refused the connection. Check the port and that SSH is running there.")
            .to_string(),
        });
    }
    if says(&["no route to host", "network is unreachable", "host is down"])
        || has_code(&[51, 64, 65, 101, 113, 10051, 10065])
    {
        return Some(
            tr("There is no network route to the host. Check the address and your network or VPN.")
                .to_string(),
        );
    }
    if says(&["handshake timed out"]) {
        return Some(match address {
            Some((host, port)) => trf!(
                "{host} accepted the connection on port {port} but did not answer as an SSH server. Check the port.",
                host = host,
                port = port
            ),
            None => tr("The other side accepted the connection but did not answer as an SSH server. Check the port.")
            .to_string(),
        });
    }
    if says(&["timed out", "connection timeout"]) || has_code(&[60, 110, 10060]) {
        return Some(match address {
            Some((host, port)) => trf!(
                "{host} did not answer on port {port}. Check the address, the port and any firewall.",
                host = host,
                port = port
            ),
            None => tr("The other side did not answer. Check the address, the port and any firewall.")
            .to_string(),
        });
    }
    if says(&[
        "connection reset",
        "connection closed",
        "closed the connection",
        "connection aborted",
        "broken pipe",
        "unexpected eof",
        "early eof",
        "disconnected",
    ]) || has_code(&[32, 53, 54, 103, 104, 10053, 10054])
    {
        return Some(match address {
            Some((host, _)) => trf!(
                "{host} closed the connection before the session opened. Check that the port is \
                 for SSH. The host may also be busy or block this computer.",
                host = host
            ),
            None => tr(
                "The other side closed the connection before the session opened. Check that \
                 the port is for SSH. The host may also be busy or block this computer.",
            )
            .to_string(),
        });
    }
    None
}

/// "Connecting to web-1 (10.0.1.11), 6 s".
/// The address, and how long it has been tried.
fn connecting_line(target: &Connection, seconds: u64) -> String {
    let address = match target.port {
        22 => target.host.clone(),
        port => format!("{}:{port}", bracket_ipv6(&target.host)),
    };
    if seconds == 0 {
        return address;
    }
    trf!(
        "{address} \u{b7} {seconds} s",
        address = address,
        seconds = seconds
    )
}

/// Prints the fingerprint of the host's own key of this type.
fn fingerprint_command(key_type: &str) -> String {
    let kind = ["ed25519", "ecdsa"]
        .into_iter()
        .find(|kind| key_type.contains(kind))
        .unwrap_or("rsa");
    format!("ssh-keygen -lf /etc/ssh/ssh_host_{kind}_key.pub")
}

/// The connect time to show, or `None` when the figure would mislead: a
/// reconnect is not what the user asked for, and a host-key or 2FA prompt
/// adds the time the user took to answer it.
fn shown_connect_time(
    elapsed: Duration,
    is_reconnect: bool,
    has_waited_on_user: bool,
) -> Option<Duration> {
    (!is_reconnect && !has_waited_on_user).then_some(elapsed)
}

/// Status line text for a finished connect, e.g. "Connected to prod-db in 380 ms".
pub(crate) fn connect_time_message(host: &str, elapsed: Duration) -> String {
    if elapsed < Duration::from_secs(10) {
        trf!(
            "Connected to {host} in {time} ms",
            host = host,
            time = elapsed.as_millis()
        )
    } else {
        let time = format!("{:.1}", elapsed.as_secs_f64());
        trf!("Connected to {host} in {time} s", host = host, time = time)
    }
}

/// The line on the "connection lost" card about edited files that were not
/// uploaded.
fn preserved_files_note(count: usize, cache_path: &str) -> String {
    trn!(
        count,
        "{count} file with unsaved changes kept in {folder}",
        "{count} files with unsaved changes kept in {folder}",
        folder = cache_path
    )
}

/// Drive one SSH connection to completion: wait for it to authenticate, build the
/// SFTP browser + terminal, then keep listening until it disconnects. Returns how
/// it ended so the caller can decide whether to reconnect.
async fn drive_connection(
    conn: SshConnection,
    connect_started: Instant,
    this: &WeakEntity<ServerSession>,
    cx: &mut AsyncApp,
) -> SessionOutcome {
    let event_rx = conn.subscribe_events();
    let mut has_waited_on_user = false;
    let mut has_waited_for_code = false;
    let mut is_ready = false;
    while let Ok(event) = event_rx.recv().await {
        match event {
            SshConnectionEvent::Connected => {
                // Spawned before the shell is awaited, so the shell request goes
                // out first: on a low MaxSessions it must get a slot before SFTP.
                let sftp_open = {
                    let conn = conn.clone();
                    cx.spawn(async move |_| open_session_sftp(&conn).await)
                };
                // A reconnect brings back as many server terminals as the session had:
                // each a fresh shell, or the tmux session it was in.
                let Ok((wanted, screens)) = this.update(cx, |session, cx| {
                    let open = session.tmux_numbers(cx);
                    let screens = match open.is_empty() {
                        true => std::mem::take(&mut session.old_screens),
                        false => session.server_screens(cx),
                    };
                    (session.tmux.on_connect(open), screens)
                }) else {
                    return SessionOutcome::Gone;
                };
                let first = wanted.first().copied().flatten();
                let mut screens = screens.into_iter();
                let log = session_recording::start(this, cx);
                let shell_result =
                    match tmux_tabs::open_shell_after(&conn, screens.next(), first, log).await {
                        Ok(opened) => {
                            let mut shells = vec![opened];
                            let extra = wanted.get(1..).unwrap_or_default();
                            shells.extend(open_extra_shells(&conn, extra, screens, this, cx).await);
                            Ok(shells)
                        }
                        Err(e) => Err(format!("Could not open a shell: {e}")),
                    };

                match shell_result {
                    Ok(shells) => {
                        let elapsed = connect_started.elapsed();
                        let built = this.update(cx, |session, cx| {
                            let is_reconnect = !session.terminals.is_empty();
                            tracing::info!(
                                target: "flint::ssh",
                                host = %session.conn_info.display_name(),
                                elapsed_ms = elapsed.as_millis() as u64,
                                is_reconnect,
                                has_waited_on_user,
                                "session ready"
                            );
                            // A transfer retried while the link was down never got a worker.
                            session.fail_session_transfers(CONNECTION_CLOSED, cx);
                            session.attach_sftp_when_open(sftp_open, cx);
                            session.replace_server_shells(shells, cx);
                            if is_reconnect {
                                session.is_terminal_focus_offered = true;
                            } else {
                                session.is_terminal_focus_pending = true;
                            }
                            session.reconnecting = None;
                            session.disconnected = None;
                            session.connect_failure = None;
                            for (entry_id, password) in
                                std::mem::take(&mut session.passwords_to_save)
                            {
                                cx.emit(ServerSessionEvent::PasswordAccepted {
                                    entry_id,
                                    password,
                                });
                            }
                            cx.emit(ServerSessionEvent::Connected {
                                elapsed: shown_connect_time(
                                    elapsed,
                                    is_reconnect,
                                    has_waited_on_user || has_waited_for_code,
                                ),
                            });
                            cx.notify();
                        });
                        if built.is_err() {
                            return SessionOutcome::Gone;
                        }
                        is_ready = true;

                        // Forwards die with the connection, so every connect
                        // starts the wanted ones again.
                        let wanted = this
                            .update(cx, |session, _| session.arm_forwards())
                            .unwrap_or_default();
                        for spec in wanted {
                            conn.start_forward(spec).await;
                        }

                        let probing = this.update(cx, |session, cx| {
                            session.probe_host(conn.clone(), cx);
                        });
                        if probing.is_err() {
                            return SessionOutcome::Gone;
                        }
                        // Keep listening for forward changes and the disconnect.
                    }
                    Err(message) => {
                        // Authenticated, but channel setup failed. That is likely
                        // transient, so let the loop reconnect.
                        tracing::warn!(target: "flint::ssh", error = message, "post-connect setup failed");
                        let Ok(entry_id) = this.update(cx, |session, _| session.server_id.clone())
                        else {
                            return SessionOutcome::Gone;
                        };
                        return SessionOutcome::Ended(ConnectFailure {
                            entry_id,
                            message,
                            is_password_rejected: false,
                            is_transient: !has_waited_on_user,
                        });
                    }
                }
            }
            SshConnectionEvent::AuthFailed { entry_id, error } => {
                tracing::warn!(target: "flint::ssh", %error, "connect failed");
                let failure = this.update(cx, |session, _| {
                    let hop = session.hop_identity(Link::Session, &entry_id);
                    ConnectFailure {
                        message: failure_message(&error, &hop),
                        is_password_rejected: matches!(error, AuthError::WrongPassword),
                        // A failed TCP connect is transient (server still
                        // booting, flaky network). A rejected credential is not.
                        // Nor is one that waited for a typed answer: another
                        // try would only ask again.
                        is_transient: matches!(error, AuthError::ConnectionFailed(_))
                            && !has_waited_on_user,
                        entry_id,
                    }
                });
                return match failure {
                    Ok(failure) => SessionOutcome::Ended(failure),
                    Err(_) => SessionOutcome::Gone,
                };
            }
            SshConnectionEvent::HostKeyPrompt(prompt) => {
                // Park the handshake on the user: show the prompt and keep
                // listening. The reply sent from respond_host_key resumes the
                // connection or ends it.
                has_waited_on_user = true;
                let shown = this.update(cx, |session, cx| {
                    session.host_key_prompt = Some(HostKeyPromptState::new(prompt));
                    cx.notify();
                });
                if shown.is_err() {
                    return SessionOutcome::Gone;
                }
            }
            SshConnectionEvent::HostKeyTrusted {
                entry_id,
                fingerprint,
            } => {
                // Verified silently against ~/.ssh/known_hosts. Record it for
                // this session's reconnect loop and persist it on the hop's own
                // entry so future connects don't depend on the known_hosts file.
                let stored = this.update(cx, |session, cx| {
                    session.trust_host_key(Link::Session, &entry_id, &fingerprint);
                    cx.emit(ServerSessionEvent::HostKeyAccepted {
                        entry_id,
                        fingerprint,
                    });
                });
                if stored.is_err() {
                    return SessionOutcome::Gone;
                }
            }
            SshConnectionEvent::AuthPrompt(prompt) => {
                // Parked like the host-key prompt: the reply sent from
                // respond_auth_prompt resumes auth or ends it.
                has_waited_on_user = true;
                let shown = this.update(cx, |session, cx| {
                    session.auth_prompt = Some(AuthPromptState::new(prompt));
                    cx.notify();
                });
                if shown.is_err() {
                    return SessionOutcome::Gone;
                }
            }
            SshConnectionEvent::WaitingForCode { entry_id, wait } => {
                has_waited_for_code = true;
                let shown = this.update(cx, |session, cx| {
                    session.show_code_wait(Link::Session, &entry_id, wait, cx)
                });
                if shown.is_err() {
                    return SessionOutcome::Gone;
                }
            }
            SshConnectionEvent::ForwardChanged { id, state } => {
                let applied = this.update(cx, |session, cx| {
                    session.apply_forward_state(&id, state, cx);
                });
                if applied.is_err() {
                    return SessionOutcome::Gone;
                }
            }
            SshConnectionEvent::X11Failed { reason } => {
                let told = this.update(cx, |session, cx| session.tell_x11_failure(reason, cx));
                if told.is_err() {
                    return SessionOutcome::Gone;
                }
            }
            SshConnectionEvent::Disconnected => break,
        }
    }
    // Also when the event channel closed without a Disconnected event.
    let lost = this.update(cx, |session, _| ConnectFailure {
        entry_id: session.server_id.clone(),
        message: CONNECTION_CLOSED.to_string(),
        is_password_rejected: false,
        // As above: a prompt nobody answered would come up again.
        is_transient: is_ready || !has_waited_on_user,
    });
    match lost {
        Ok(failure) => SessionOutcome::Ended(failure),
        Err(_) => SessionOutcome::Gone,
    }
}

pub struct ServerSession {
    pub server_id: String,
    pub conn_info: Connection,
    /// The remote system, once the probe after connect has named it.
    pub(crate) os: Option<String>,
    /// The host's colour index, as of the vault's last change.
    pub(crate) color: Option<u8>,
    /// Why programs on the host cannot open windows here, as last told.
    told_x11_failure: Option<String>,
    pub(crate) tmux: TmuxSessions,
    /// From the tab this one replaces, for the first connect.
    pub(crate) old_screens: Vec<OldScreen>,
    /// The start of the attempt, or the last answer the user gave during it.
    connecting_since: Instant,
    /// The keys go to the files once they are there.
    is_files_focus_pending: bool,
    /// The panes a reconnect has replaced. If they had the keys, the new ones get them.
    files_before_reconnect: Option<[FocusHandle; 2]>,
    /// The host key card on screen, and what had the keys before it.
    host_key_focus: Option<(FocusHandle, Option<FocusHandle>)>,
    /// When the next one-time code may be sent, while a sign-in waits for it.
    code_wait_until: Option<Instant>,
    pub connection: Option<SshConnection>,
    pub browser: Option<Entity<SftpBrowser>>,
    /// One per shell, all on the same connection. Empty until connected.
    /// See [`crate::ui::terminal_tabs`].
    pub(crate) terminals: Vec<Entity<TerminalView>>,
    /// Index into `terminals` of the tab on screen.
    pub(crate) active_terminal: usize,
    pub(crate) tab_scroll: gpui::ScrollHandle,
    /// The tab being renamed and its name field.
    pub(crate) tab_rename: Option<(Entity<TerminalView>, Entity<InputState>)>,
    /// The terminal tab whose right-click menu is open, and where.
    pub(crate) tab_menu: Option<(usize, gpui::Point<gpui::Pixels>)>,
    /// The active terminal should take the keyboard on the next render.
    pub(crate) is_terminal_focus_pending: bool,
    /// Like the one above, but a file or a field that has the keys keeps them.
    pub(crate) is_terminal_focus_offered: bool,
    /// The file panes are hidden and the terminal fills the tab.
    pub(crate) is_sftp_hidden: bool,
    /// The server's shell history, kept so a terminal tab opened later gets
    /// the same suggestions as the first.
    pub(crate) shell_history: Vec<String>,
    /// Folders persisted for this host, used to seed the first browser build so
    /// a restart reopens them. Later reconnects use the live browser's paths.
    initial_restore: Option<RestorePaths>,
    pub disconnected: Option<DisconnectedState>,
    /// Why a session that never connected stopped trying. Drives the "could
    /// not connect" card; the reconnect loop waits there for a retry.
    connect_failure: Option<ConnectFailure>,
    /// The password field on that card. Created lazily on the first render
    /// that shows it: the reconnect loop has no `Window` to create it with.
    password_input: Option<Entity<InputState>>,
    is_saving_password: bool,
    /// Passwords typed on the card, one per hop, held until the whole route
    /// connects. A jumped session can ask for the bastion's and then the
    /// target's, so an earlier one must outlive a later failure.
    passwords_to_save: Vec<(String, Zeroizing<String>)>,
    /// Whether the terminals may offer the saved login password to `sudo`.
    /// Off for a team host: its password is not the user's own.
    pub(crate) can_offer_password: bool,
    is_opening_root: bool,
    /// Where the login user's `~` is, known once SFTP is open.
    home_dir: Option<String>,
    /// `Some(attempt)` while an automatic reconnect is in flight (drives the
    /// "Reconnecting" banner). `None` once connected or permanently given up.
    pub reconnecting: Option<u32>,
    /// Cuts a reconnect backoff short. The loop waits on this alongside its
    /// timer, so a system wake retries at once instead of sitting out a delay
    /// that was measured against a network the machine took down with it.
    /// It also restarts the loop while it waits on the "could not connect" card.
    retry_now: async_channel::Sender<()>,
    /// A host-key decision blocking the in-flight handshake, rendered as a
    /// modal overlay. `None` when no prompt is pending.
    pub host_key_prompt: Option<HostKeyPromptState>,
    /// A keyboard-interactive challenge blocking the in-flight auth, rendered
    /// as a modal overlay. `None` when no prompt is pending.
    pub auth_prompt: Option<AuthPromptState>,
    /// The connection to another saved server shown in the left file pane.
    /// `None` while that pane shows this computer.
    pub(crate) peer: Option<PeerLink>,
    /// The path this session connects over: the bastions in front of the host,
    /// the host itself, and the fingerprints to trust silently. Shared with the
    /// reconnect loop, which respawns from it: accepting a key mid-session
    /// updates the matching hop so later reconnects don't re-prompt.
    pub(crate) route: Arc<Mutex<SshRoute>>,
    /// Edited files that differ from the host, in the order they are asked about.
    /// With a `ReopenedFile` the user was opening it; without, a sync found it.
    pub pending_conflict: VecDeque<(PathBuf, Option<ReopenedFile>)>,
    /// Active ad-hoc SFTP transfers (newest last).
    pub transfers: Vec<TransferTask>,
    /// Finished transfers, newest first, capped at [`HISTORY_CAP`].
    pub transfer_history: Vec<TransferTask>,
    /// The transfers finished since the queue was last empty.
    transfer_batch: TransferBatch,
    /// Whether the tasks popover is open.
    pub tasks_open: bool,
    /// The host's saved port forwards and their live state.
    pub forwards: Vec<ForwardRuntime>,
    /// Whether the forwards popover is open.
    pub forwards_open: bool,
    /// A 1 s repaint loop is live, see `ensure_tick`.
    ticking: bool,
    pub(crate) connection_generation: u64,
    file_associations: SharedFileAssociations,
    /// Drag state for the resizable SFTP / terminal split.
    split_state: Entity<ResizableState>,
    /// The divider when the terminal sits next to the files. Kept apart so
    /// each layout remembers its own sizes.
    split_state_beside: Entity<ResizableState>,
    _connect_task: Task<()>,
    /// Holds a clone of the connection, which stays open as long as any
    /// clone lives. Kept here so that it ends with the session.
    probe_task: Option<Task<()>>,
    /// Checks a connected session after a system wake.
    wake_probe: Option<Task<()>>,
    /// Opens SFTP after the shell is up and builds the browser from it.
    sftp_task: Option<Task<()>>,
    /// Why SFTP did not open on this connection. The terminal works without it.
    sftp_error: Option<String>,
    /// Polls only while on screen. Made here and not on first show: gpui
    /// does not redraw a cached view for an entity created during a render.
    pub(crate) server_panel: Entity<ServerPanel>,
    /// A terminal on this computer: no connection, no file panes, no panel.
    pub(crate) is_local: bool,
    /// Several terminal tabs on screen at once.
    pub(crate) split: crate::ui::terminal_tabs::SplitPanes,
    /// The shell being opened goes into a new pane.
    pub(crate) is_split_pending: bool,
    pub(crate) unseen: UnseenOutput,
}

impl EventEmitter<ServerSessionEvent> for ServerSession {}

/// Whether a session printed something while another one was in front.
#[derive(Default)]
pub(crate) struct UnseenOutput {
    pub(crate) is_shown: bool,
    // The connect and the first prompt are no news: output counts only after the first look.
    has_been_shown: bool,
    pub(crate) has_unseen: bool,
}

impl UnseenOutput {
    /// True when the flag goes up, so the sidebar is told once, not per chunk.
    pub(crate) fn note_output(&mut self) -> bool {
        if self.is_shown || !self.has_been_shown || self.has_unseen {
            return false;
        }
        self.has_unseen = true;
        true
    }

    pub(crate) fn set_shown(&mut self, is_shown: bool) {
        self.is_shown = is_shown;
        if is_shown {
            self.has_been_shown = true;
            self.has_unseen = false;
        }
    }
}

impl ServerSession {
    pub fn start_connect(
        conn_info: Connection,
        route: SshRoute,
        initial_restore: Option<RestorePaths>,
        forwards: Vec<ForwardRuntime>,
        file_associations: SharedFileAssociations,
        vault_state: Entity<VaultState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let server_id = conn_info.id.clone();
        let stored_conn = conn_info.clone();
        let session = cx.entity().downgrade();
        let server_panel = cx.new(|cx| ServerPanel::new(session, vault_state, cx));
        cx.subscribe(&server_panel, Self::on_server_panel_event)
            .detach();

        let route = Arc::new(Mutex::new(route));

        // Capacity 1: repeated nudges collapse into one pending retry.
        let (retry_tx, retry_rx) = async_channel::bounded::<()>(1);

        // First connection. The reconnect loop spawns later ones from a fresh
        // clone of the route, so the credentials it carries stay available.
        let mut connect_started = Instant::now();
        let ssh_conn = SshConnection::spawn(route.lock().expect("route mutex").clone());

        let task = {
            let first_conn = ssh_conn.clone();
            let route = route.clone();
            let retry_rx = retry_rx.clone();
            cx.spawn(async move |this, cx| {
                let mut conn = first_conn;
                let mut ladder = ReconnectLadder::default();
                loop {
                    // Publish the active connection (and any reconnect status) so the
                    // UI and snippet runs see the live handle.
                    if this
                        .update(cx, |session, cx| {
                            session.connection = Some(conn.clone());
                            session.connection_generation =
                                session.connection_generation.wrapping_add(1);
                            session.connecting_since = connect_started;
                            session.reconnecting = (ladder.attempt > 0).then_some(ladder.attempt);
                            // Prompts from a dead connection cannot be
                            // answered. Drop them so a stale modal does not
                            // stay over the reconnect or lost screen.
                            session.auth_prompt = None;
                            session.host_key_prompt = None;
                            // Forwards never survive a connection, so a row
                            // still showing "bound" would be lying.
                            for forward in session.forwards.iter_mut() {
                                forward.state = ForwardState::Stopped { reason: None };
                            }
                            session.ensure_tick(cx);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }

                    let failure =
                        match drive_connection(conn.clone(), connect_started, &this, cx).await {
                            SessionOutcome::Gone => break,
                            SessionOutcome::Ended(failure) => failure,
                        };
                    // The workers of this connection went down without a final
                    // report. The left server stays connected, and so does a
                    // transfer between it and this computer.
                    let Ok((has_connected, has_recovered)) = this.update(cx, |session, cx| {
                        session.sftp_task = None;
                        // Its clone would keep a silent connection open.
                        session.probe_task = None;
                        session.fail_open_transfers(&failure.message, cx);
                        // Only a connect that got through clears `reconnecting`.
                        (
                            !session.terminals.is_empty(),
                            session.reconnecting.is_none(),
                        )
                    }) else {
                        break;
                    };
                    // A nudge that came during a retry (a wake, "Try now")
                    // starts the wait over. One that came while the link was
                    // healthy says nothing about it.
                    let was_nudged = retry_rx.try_recv().is_ok();
                    if has_recovered {
                        ladder = ReconnectLadder::default();
                    } else if was_nudged {
                        ladder.restart();
                    }

                    // The retry ladder is for a link that dropped. A host that
                    // never connected is more likely mistyped than flaky, so
                    // the user gets the reason at once instead of a long wait.
                    let delay = (has_connected && failure.is_transient)
                        .then(|| ladder.next_delay(Instant::now()))
                        .flatten();
                    if let Some(delay) = delay {
                        if this
                            .update(cx, |session, cx| {
                                session.reconnecting = Some(ladder.attempt);
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                        let timer = cx.background_executor().timer(delay);
                        let nudge = finish_within(retry_rx.recv(), timer).await;
                        if nudge.is_some() {
                            ladder.restart();
                        }
                    } else {
                        if this
                            .update(cx, |session, cx| session.give_up(failure, cx))
                            .is_err()
                            || has_connected
                        {
                            break;
                        }
                        // A connect that got as far as logging in is still
                        // open. Dropping the last handle closes it, so it does
                        // not sit idle behind the error card.
                        drop(conn);
                        // The error card is up. Wait there until the user (or a
                        // system wake) asks for another try.
                        while retry_rx.try_recv().is_ok() {}
                        if retry_rx.recv().await.is_err() {
                            break;
                        }
                    }
                    connect_started = Instant::now();
                    // Clone out of the mutex in one statement: the guard must
                    // not be alive across the next await.
                    conn = SshConnection::spawn(route.lock().expect("route mutex").clone());
                }
            })
        };

        Self {
            server_id,
            conn_info: stored_conn,
            os: None,
            color: None,
            told_x11_failure: None,
            tmux: TmuxSessions::default(),
            old_screens: Vec::new(),
            connecting_since: Instant::now(),
            is_files_focus_pending: false,
            files_before_reconnect: None,
            host_key_focus: None,
            code_wait_until: None,
            connection: Some(ssh_conn),
            browser: None,
            terminals: Vec::new(),
            active_terminal: 0,
            tab_scroll: gpui::ScrollHandle::new(),
            tab_rename: None,
            tab_menu: None,
            is_terminal_focus_pending: false,
            is_terminal_focus_offered: false,
            is_sftp_hidden: !Preferences::is_files_shown_on_open(cx),
            shell_history: Vec::new(),
            initial_restore,
            disconnected: None,
            connect_failure: None,
            password_input: None,
            is_saving_password: true,
            passwords_to_save: Vec::new(),
            can_offer_password: false,
            is_opening_root: false,
            home_dir: None,
            reconnecting: None,
            host_key_prompt: None,
            auth_prompt: None,
            peer: None,
            retry_now: retry_tx,
            route,
            pending_conflict: VecDeque::new(),
            transfers: Vec::new(),
            transfer_history: Vec::new(),
            transfer_batch: TransferBatch::default(),
            tasks_open: false,
            forwards,
            forwards_open: false,
            ticking: false,
            connection_generation: 0,
            file_associations,
            split_state: cx.new(|_| ResizableState::default()),
            split_state_beside: cx.new(|_| ResizableState::default()),
            _connect_task: task,
            probe_task: None,
            wake_probe: None,
            sftp_task: None,
            sftp_error: None,
            server_panel,
            is_local: false,
            split: None,
            is_split_pending: false,
            unseen: UnseenOutput::default(),
        }
    }

    /// A tab with a shell on this computer. It never connects anywhere, so the
    /// SSH parts are left empty and idle.
    pub fn start_local(
        shell: ShellHandle,
        file_associations: SharedFileAssociations,
        vault_state: Entity<VaultState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let server_id = format!(
            "{}{}",
            crate::ui::sidebar::LOCAL_SESSION_PREFIX,
            uuid::Uuid::new_v4()
        );
        let conn_info = Connection {
            id: server_id.clone(),
            name: tr("Local").to_string(),
            host: tr("this computer").to_string(),
            port: 0,
            username: String::new(),
        };
        let session = cx.entity().downgrade();
        let server_panel = cx.new(|cx| ServerPanel::new(session, vault_state, cx));
        let (retry_tx, _) = async_channel::bounded::<()>(1);
        let route = SshRoute {
            jumps: Vec::new(),
            target: crate::ssh::SshHop {
                entry_id: server_id.clone(),
                label: String::new(),
                host: String::new(),
                port: 0,
                username: String::new(),
                credential: AuthCredential::Agent,
                expected_host_key: None,
                totp: None,
                forward_agent: false,
                forward_x11: None,
                is_legacy: false,
                text_encoding: None,
            },
            proxy: None,
        };
        let mut local = Self {
            server_id,
            conn_info,
            os: None,
            color: None,
            told_x11_failure: None,
            tmux: TmuxSessions::default(),
            old_screens: Vec::new(),
            connecting_since: Instant::now(),
            is_files_focus_pending: false,
            files_before_reconnect: None,
            host_key_focus: None,
            code_wait_until: None,
            connection: None,
            browser: None,
            terminals: Vec::new(),
            active_terminal: 0,
            tab_scroll: gpui::ScrollHandle::new(),
            tab_rename: None,
            tab_menu: None,
            is_terminal_focus_pending: true,
            is_terminal_focus_offered: false,
            is_sftp_hidden: true,
            shell_history: Vec::new(),
            initial_restore: None,
            disconnected: None,
            connect_failure: None,
            password_input: None,
            is_saving_password: false,
            passwords_to_save: Vec::new(),
            can_offer_password: false,
            is_opening_root: false,
            home_dir: None,
            reconnecting: None,
            host_key_prompt: None,
            auth_prompt: None,
            peer: None,
            retry_now: retry_tx,
            route: Arc::new(Mutex::new(route)),
            pending_conflict: VecDeque::new(),
            transfers: Vec::new(),
            transfer_history: Vec::new(),
            transfer_batch: TransferBatch::default(),
            tasks_open: false,
            forwards: Vec::new(),
            forwards_open: false,
            ticking: false,
            connection_generation: 0,
            file_associations,
            split_state: cx.new(|_| ResizableState::default()),
            split_state_beside: cx.new(|_| ResizableState::default()),
            _connect_task: Task::ready(()),
            probe_task: None,
            wake_probe: None,
            sftp_task: None,
            sftp_error: None,
            server_panel,
            is_local: true,
            split: None,
            is_split_pending: false,
            unseen: UnseenOutput::default(),
        };
        local.add_terminal(shell, true, None, cx);
        tracing::info!("local terminal opened");
        local
    }

    /// The machine just woke from sleep. A reconnect backoff that is still
    /// counting down was measured against a network that went away with the
    /// machine, so retry at once. A session that already gave up is restarted
    /// from scratch (see `is_reconnected_after_wake`), and one that looks
    /// connected is checked.
    pub fn retry_after_wake(&mut self, cx: &mut Context<Self>) {
        // Its connection is its own, whatever the session's does.
        self.probe_peer_after_wake(cx);
        if self.reconnecting.is_some() {
            let _ = self.retry_now.try_send(());
            return;
        }
        // A first connect that failed for a network reason may have been
        // tried against a network that was not up yet.
        if self
            .connect_failure
            .as_ref()
            .is_some_and(|failure| failure.is_transient)
        {
            tracing::info!(
                target: "flint::ssh",
                host = %self.conn_info.display_name(),
                "system wake: retrying a failed connect",
            );
            self.retry_connect(cx);
            return;
        }
        if self
            .disconnected
            .as_ref()
            .is_some_and(DisconnectedState::is_reconnected_after_wake)
        {
            tracing::info!(
                target: "flint::ssh",
                host = %self.conn_info.display_name(),
                "system wake: reconnecting a dropped session",
            );
            cx.emit(ServerSessionEvent::ReconnectRequested);
            return;
        }
        self.probe_after_wake(cx);
    }

    /// The link may have died in the sleep without a word: silence hands it
    /// to the reconnect loop.
    fn probe_after_wake(&mut self, cx: &mut Context<Self>) {
        let has_prompt = self.host_key_prompt.is_some() || self.auth_prompt.is_some();
        if self.is_local || !self.is_connected() || self.terminals.is_empty() || has_prompt {
            return;
        }
        let Some(conn) = self.connection.clone() else {
            return;
        };
        let generation = self.connection_generation;
        // Replaces the probe of an earlier wake, so the full time counts from this one.
        self.wake_probe = Some(cx.spawn(async move |this, cx| {
            if is_alive_after_wake(&conn, cx).await {
                return;
            }
            this.update(cx, |session, _| {
                if session.connection_generation != generation {
                    return;
                }
                tracing::warn!(
                    target: "flint::ssh",
                    host = %session.conn_info.display_name(),
                    "system wake: the connection is silent, reconnecting",
                );
                // Ends `drive_connection`, which waits on these events.
                conn.subscribe_events().close();
            })
            .ok();
        }));
    }

    /// The connection and the name of the tmux session `terminal` is in.
    fn tmux_session_of(&self, terminal: &TerminalView) -> Option<(SshConnection, String)> {
        let tmux = terminal.tmux.filter(|tmux| tmux.is_inside())?;
        Some((self.connection.clone()?, session_name(tmux.number)))
    }

    /// What keeps a snippet from the shell in the server's terminal now.
    pub(crate) fn snippet_obstacle(&self, cx: &App) -> Task<Option<SnippetObstacle>> {
        let Some(terminal) = self.server_terminal(cx).map(|terminal| terminal.read(cx)) else {
            return Task::ready(None);
        };
        let is_alt_screen = terminal
            .last_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.alt_screen);
        let shell = terminal.shell.clone();
        let tmux = self.tmux_session_of(terminal);
        cx.spawn(async move |_| {
            let is_pane_busy = match tmux {
                Some((connection, session)) => is_tmux_pane_busy(&connection, &session).await,
                None => None,
            };
            snippet_obstacle(is_pane_busy, is_alt_screen, shell.is_at_password_prompt())
        })
    }

    /// Type `cd <path>` into this session's shell and run it.
    fn cd_terminal_to(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(terminal) = self.server_terminal(cx).map(|terminal| terminal.read(cx)) else {
            cx.emit(ServerSessionEvent::Failed(
                tr("No terminal in this session").to_string(),
            ));
            return;
        };
        let is_alt_screen = terminal
            .last_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.alt_screen);
        let shell = terminal.shell.clone();
        let folder = shell.folder();
        let Some((conn, session)) = self.tmux_session_of(terminal) else {
            self.send_cd(shell, cd_refusal(&folder, None, is_alt_screen), path, cx);
            return;
        };
        let path = path.to_string();
        cx.spawn(async move |this, cx| {
            let pane = conn.tmux_pane(&session).await;
            let refusal = cd_refusal(&folder, pane.as_ref(), is_alt_screen);
            this.update(cx, |this, cx| this.send_cd(shell, refusal, &path, cx))
                .ok();
        })
        .detach();
    }

    fn send_cd(
        &self,
        shell: ShellHandle,
        refusal: Option<String>,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = refusal {
            cx.emit(ServerSessionEvent::Failed(reason));
            return;
        }
        let Some(input) = crate::shell::cd_input(path) else {
            cx.emit(ServerSessionEvent::Failed(
                tr("Can't cd: the folder name has a control character").to_string(),
            ));
            return;
        };
        tracing::debug!(path, "cd terminal to the file pane folder");
        cx.spawn(async move |_, _| {
            shell.send_input(input).await;
        })
        .detach();
    }

    /// Show the folder of the server terminal in front in the session's pane.
    pub(crate) fn go_to_terminal_folder(&mut self, cx: &mut Context<Self>) {
        let Some(terminal) = self.server_terminal(cx).filter(|_| !self.is_local) else {
            cx.emit(ServerSessionEvent::Failed(
                tr("No terminal in this session").to_string(),
            ));
            return;
        };
        let terminal = terminal.read(cx);
        // tmux keeps to itself what the shell tells about its folder.
        if let Some((conn, session)) = self.tmux_session_of(terminal) {
            cx.spawn(async move |this, cx| {
                let folder = tmux_folder(conn.tmux_pane(&session).await);
                this.update(cx, |this, cx| this.show_terminal_folder(folder, cx))
                    .ok();
            })
            .detach();
            return;
        }
        let (folder, home) = (terminal.shell.folder(), self.home_dir.as_deref());
        let folder = terminal_folder_path(folder, &self.conn_info.username, home);
        self.show_terminal_folder(folder, cx);
    }

    fn show_terminal_folder(&mut self, folder: Result<String, String>, cx: &mut Context<Self>) {
        match folder {
            Ok(path) => {
                if let Some(browser) = self.browser.clone() {
                    browser.update(cx, |browser, cx| browser.open_session_folder(path, cx));
                }
                // Without a browser it shows why there are no files.
                self.show_file_panes(cx);
            }
            Err(reason) => cx.emit(ServerSessionEvent::Failed(reason)),
        }
    }

    /// Switch the session's file pane to root. `typed` is what the user gave in
    /// the dialog; without it sudo is tried with no password, then with the saved
    /// one where a `sudo` prompt in the terminal would offer it.
    pub(crate) fn open_as_root(
        &mut self,
        typed: Option<Zeroizing<String>>,
        cx: &mut Context<Self>,
    ) {
        let (Some(conn), Some(browser)) = (self.connection.clone(), self.browser.clone()) else {
            return;
        };
        if self.is_opening_root || !self.is_connected() {
            return;
        }
        if let Some(reason) = browser.read(cx).user_switch_refusal() {
            cx.emit(ServerSessionEvent::Failed(reason));
            return;
        }
        self.is_opening_root = true;
        cx.emit(ServerSessionEvent::StatusChanged(
            tr("Opening files as root\u{2026}").to_string(),
        ));
        let saved = self.saved_sudo_password().filter(|_| typed.is_none());
        cx.spawn(async move |this, cx| {
            let mut opened = conn
                .open_root_sftp(typed.as_deref().map(String::as_str))
                .await;
            let mut error = tr("Wrong password.");
            if let (Err(RootSftpError::PasswordNeeded), Some(saved)) = (&opened, saved) {
                opened = conn.open_root_sftp(Some(saved.as_str())).await;
                error = tr("Sudo did not take the saved password.");
            }
            this.update(cx, |session, cx| {
                session.is_opening_root = false;
                // A reconnect starts as the normal user.
                if session.browser.as_ref() != Some(&browser) {
                    return;
                }
                match opened {
                    Ok(root) => browser.update(cx, |browser, cx| browser.become_root(root, cx)),
                    Err(RootSftpError::PasswordNeeded) => {
                        cx.emit(ServerSessionEvent::SudoPasswordNeeded { error: None })
                    }
                    Err(RootSftpError::WrongPassword) => {
                        let error = Some(error.to_string());
                        cx.emit(ServerSessionEvent::SudoPasswordNeeded { error })
                    }
                    Err(error) => cx.emit(ServerSessionEvent::Failed(tr_error(&error))),
                }
            })
            .ok();
        })
        .detach();
    }

    /// The session never connected and is showing the "could not connect" card.
    pub fn has_connect_failure(&self) -> bool {
        self.connect_failure.is_some()
    }

    /// Whether that card is about this vault entry: the tab's own host, or the
    /// jump host that failed on the way to it.
    pub fn has_connect_failure_for(&self, entry_id: &str) -> bool {
        self.connect_failure
            .as_ref()
            .is_some_and(|failure| self.server_id == entry_id || failure.entry_id == entry_id)
    }

    /// Move a transfer from the running list to the history. Does nothing for
    /// an id that is not running, so a second report is harmless.
    pub(crate) fn finish_transfer(
        &mut self,
        id: u64,
        outcome: TransferOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(pos) = self.transfers.iter().position(|t| t.id == id) else {
            return;
        };
        let mut task = self.transfers.remove(pos);
        // A dropped final progress tick (throttled, or try_send onto a full
        // channel) can leave a completed transfer stuck below 100%. Snap it
        // so the history row shows the real end state.
        if matches!(outcome, TransferOutcome::Done { .. }) && task.total > 0 {
            task.done = task.total;
        }
        // Canceled while it waited: the history row must not say it still waits.
        task.is_queued = false;
        task.outcome = Some(outcome.clone());
        task.finished_at = Some(Instant::now());
        self.transfer_batch.add(&task.name, task.kind, &outcome);
        cx.emit(ServerSessionEvent::TransferFinished {
            name: task.name.clone(),
            kind: task.kind,
            route: task.route.clone(),
            outcome,
        });
        self.transfer_history.insert(0, task);
        let cap = HISTORY_CAP.min(self.transfer_history.len());
        let dropped = self.transfer_history.split_off(cap);
        self.forget_transfers(&dropped, cx);
        self.end_batch_if_idle(cx);
        cx.notify();
    }

    /// Their rows are gone, so nothing can resume them.
    pub(crate) fn forget_transfers(&self, tasks: &[TransferTask], cx: &mut Context<Self>) {
        let ids: Vec<u64> = tasks.iter().map(|task| task.id).collect();
        if let Some(browser) = self.browser.as_ref().filter(|_| !ids.is_empty()) {
            browser.update(cx, |browser, cx| browser.forget_stopped(&ids, cx));
        }
    }

    /// How many run, and how many are paused.
    pub(crate) fn transfer_counts(&self) -> (usize, usize) {
        let paused = self.transfers.iter().filter(|t| t.is_paused).count();
        (self.transfers.len() - paused, paused)
    }

    /// Those of them that a quit does not lose.
    pub(crate) fn transfers_kept_on_quit(&self, cx: &App) -> (usize, usize) {
        let browser = self.browser.as_ref();
        browser.map_or((0, 0), |browser| browser.read(cx).kept_on_quit(cx))
    }

    fn has_running_transfer(&self) -> bool {
        self.transfers.iter().any(|t| !t.is_paused)
    }

    fn end_batch_if_idle(&mut self, cx: &mut Context<Self>) {
        if self.has_running_transfer() || self.transfer_batch.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.transfer_batch);
        cx.emit(ServerSessionEvent::TransferBatchFinished(batch));
    }

    /// The session's own connection is gone: end every transfer that ran
    /// over it as failed, since no worker is left to report them. The browser
    /// is told as well, so nothing new starts on that connection.
    fn fail_open_transfers(&mut self, reason: &str, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.session_ended(cx));
        }
        self.fail_session_transfers(reason, cx);
    }

    fn fail_session_transfers(&mut self, reason: &str, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self
            .transfers
            .iter()
            .filter(|t| t.uses_session && !t.is_paused)
            .map(|t| t.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        tracing::warn!(
            target: "flint::sftp",
            host = %self.conn_info.display_name(),
            count = ids.len(),
            reason,
            "connection ended with transfers still running",
        );
        for id in ids {
            if let Some(task) = self.transfers.iter().find(|t| t.id == id) {
                task.request_cancel();
            }
            self.finish_transfer(id, TransferOutcome::Failed(reason.to_string()), cx);
        }
    }

    /// Build the file browser once its SFTP channels are open. The terminal
    /// does not wait for it. Dropping the task (tab closed, link lost) stops it.
    fn attach_sftp_when_open(&mut self, sftp_open: Task<SessionSftp>, cx: &mut Context<Self>) {
        self.sftp_error = None;
        self.sftp_task = Some(cx.spawn(async move |this, cx| {
            let opened = sftp_open.await;
            this.update(cx, |session, cx| match opened {
                Ok((primary, prefetch, home_dir)) => {
                    session.attach_browser(primary, prefetch, home_dir, cx);
                    cx.notify();
                }
                Err(message) => {
                    tracing::error!(
                        target: "flint::sftp",
                        host = %session.conn_info.display_name(),
                        error = %message,
                        "sftp open failed, the terminal stays"
                    );
                    cx.emit(ServerSessionEvent::StatusChanged(message.clone()));
                    session.sftp_error = Some(message);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn retry_sftp(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.connection.clone() else {
            return;
        };
        let sftp_open = cx.spawn(async move |_, _| open_session_sftp(&conn).await);
        self.attach_sftp_when_open(sftp_open, cx);
        cx.notify();
    }

    fn attach_browser(
        &mut self,
        primary: SftpHandle,
        prefetch: Option<SftpHandle>,
        home_dir: String,
        cx: &mut Context<Self>,
    ) {
        self.home_dir = Some(home_dir.clone());
        let conn_info = self.conn_info.clone();
        let file_associations = self.file_associations.clone();
        // On a reconnect, carry over the folders the old
        // browser was showing. On the first connect, use the
        // folders saved for this host, so a restart opens
        // where the user left off.
        let restore: Option<RestorePaths> = self
            .browser
            .as_ref()
            .map(|b| b.read(cx).current_paths(cx))
            .or_else(|| self.initial_restore.clone());
        // The left server has its own connection, which
        // outlived this one. Its pane moves to the new
        // browser with the transfers that only use it.
        let left_server = self
            .browser
            .as_ref()
            .and_then(|old| old.update(cx, |old, _| old.take_left_server()));
        // Files open for editing keep syncing; a tab closed
        // later must still know which of them hold unsaved work.
        let open_files = self
            .browser
            .as_ref()
            .map(|old| old.update(cx, |old, _| old.take_open_files()))
            .unwrap_or_default();
        let editor = self
            .browser
            .as_ref()
            .and_then(|old| old.update(cx, |old, _| old.take_editor()));
        let browser = cx.new(|cx| {
            SftpBrowser::new(
                conn_info,
                primary,
                prefetch,
                home_dir,
                file_associations,
                restore,
                cx,
            )
        });
        cx.subscribe(&browser, |this, _browser, event, cx| match event {
            BrowserEvent::StatusChanged(msg) => {
                cx.emit(ServerSessionEvent::StatusChanged(msg.clone()));
            }
            BrowserEvent::Progress { text, is_task } => {
                cx.emit(ServerSessionEvent::Progress {
                    text: text.clone(),
                    is_task: *is_task,
                });
            }
            BrowserEvent::Error(msg) => {
                cx.emit(ServerSessionEvent::Failed(capitalize_first(&tr_error(msg))));
            }
            BrowserEvent::ConflictDetected { local, .. } => {
                if this.pending_conflict.iter().any(|(file, _)| file == local) {
                    return;
                }
                this.pending_conflict.push_back((local.clone(), None));
                // Later ones wait for the dialog of the first.
                if this.pending_conflict.len() == 1 {
                    cx.emit(ServerSessionEvent::ConflictDetected);
                }
            }
            BrowserEvent::ReopenQuestion { local, reopened } => {
                this.pending_conflict.retain(|(file, _)| file != local);
                this.pending_conflict
                    .push_back((local.clone(), reopened.clone()));
                // Always: the user waits for it, and an earlier dialog may be gone.
                cx.emit(ServerSessionEvent::ConflictDetected);
            }
            BrowserEvent::TransferConflict => {
                cx.emit(ServerSessionEvent::TransferConflict);
            }
            BrowserEvent::CdTerminalHere(path) => {
                this.cd_terminal_to(path, cx);
            }
            BrowserEvent::TerminalFolderRequested => this.go_to_terminal_folder(cx),
            BrowserEvent::OpenAsRootRequested => this.open_as_root(None, cx),
            BrowserEvent::LeaveRootQuestion { failed } => {
                cx.emit(ServerSessionEvent::LeaveRootQuestion {
                    failed: failed.clone(),
                });
            }
            BrowserEvent::EditInTerminal(path) => {
                this.edit_in_terminal(path.clone(), cx);
            }
            BrowserEvent::RequestPickerForFile { extension, local } => {
                cx.emit(ServerSessionEvent::PickerRequested {
                    extension: extension.clone(),
                    local: local.clone(),
                });
            }
            BrowserEvent::PathsChanged { local, remote } => {
                cx.emit(ServerSessionEvent::PathsChanged {
                    local: local.clone(),
                    remote: remote.clone(),
                });
            }
            BrowserEvent::TransferStarted {
                id,
                name,
                kind,
                route,
                uses_session,
                cancel,
            } => {
                this.transfers.push(TransferTask {
                    id: *id,
                    name: name.clone(),
                    kind: *kind,
                    route: route.clone(),
                    uses_session: *uses_session,
                    done: 0,
                    total: 0,
                    is_queued: false,
                    is_paused: false,
                    started: Instant::now(),
                    rate: TransferRate::default(),
                    outcome: None,
                    finished_at: None,
                    expanded: false,
                    cancel: cancel.clone(),
                });
                this.ensure_tick(cx);
                cx.notify();
            }
            BrowserEvent::TransferProgress { id, done, total } => {
                if let Some(t) = this.transfers.iter_mut().find(|t| t.id == *id) {
                    t.done = *done;
                    t.total = *total;
                    t.rate.record(Instant::now(), *done);
                    cx.notify();
                }
            }
            BrowserEvent::TransferWaiting { id, is_waiting } => {
                if let Some(t) = this.transfers.iter_mut().find(|t| t.id == *id) {
                    t.is_queued = *is_waiting;
                    // Time and speed count from the moment
                    // the bytes start to move.
                    if !is_waiting {
                        t.started = Instant::now();
                        t.rate.reset();
                    }
                    cx.notify();
                }
            }
            BrowserEvent::TransferPaused { id } => {
                if let Some(t) = this.transfers.iter_mut().find(|t| t.id == *id) {
                    t.is_paused = true;
                    t.is_queued = false;
                    t.rate.reset();
                    this.end_batch_if_idle(cx);
                    cx.notify();
                }
            }
            BrowserEvent::TransferFinished { id, outcome } => {
                this.finish_transfer(*id, outcome.clone(), cx);
            }
            BrowserEvent::LeftSourcePickerRequested => {
                cx.emit(ServerSessionEvent::LeftSourcePickerRequested);
            }
            BrowserEvent::PeerRetryRequested { password } => {
                this.retry_peer(password.clone(), cx);
            }
            BrowserEvent::UseLocalRequested => {
                this.use_local_left(cx);
            }
        })
        .detach();
        let old_browser = self.browser.clone();
        browser.update(cx, |browser, cx| {
            browser.adopt_open_files(open_files, cx);
            if let Some(editor) = editor {
                browser.adopt_editor(editor, cx);
            }
            if let Some(old) = old_browser {
                old.update(cx, |old, _| browser.adopt_stopped_transfers(old));
            }
            browser.restore_kept(cx);
        });
        let old = self.browser.replace(browser);
        self.files_before_reconnect = old.map(|old| old.read(cx).pane_focus_handles(cx));
        self.restore_peer(left_server, cx);
    }

    /// Stop trying. A session that was connected keeps its panes under the
    /// "connection lost" modal; one that never connected shows the error card.
    fn give_up(&mut self, failure: ConnectFailure, cx: &mut Context<Self>) {
        tracing::warn!(
            target: "flint::ssh",
            host = %self.conn_info.display_name(),
            reason = %failure.message,
            "giving up on the connection",
        );
        self.connection = None;
        self.probe_task = None;
        self.reconnecting = None;
        // Nothing is left to answer these prompts.
        self.auth_prompt = None;
        self.host_key_prompt = None;
        // The left server is of no use behind the "connection lost" modal.
        self.drop_peer(cx);
        // The last connection took every forward down with it.
        for forward in self.forwards.iter_mut() {
            forward.state = ForwardState::Stopped { reason: None };
        }
        if self.terminals.is_empty() {
            self.connect_failure = Some(failure);
        } else {
            let preserved = match &self.browser {
                Some(browser) => browser.update(cx, |b, cx| b.cleanup_on_disconnect(cx)),
                None => PreservedFiles {
                    count: 0,
                    cache_root: PathBuf::new(),
                },
            };
            self.disconnected = Some(DisconnectedState {
                host: self.conn_info.display_name().to_string(),
                preserved,
                reason: failure.message,
                is_transient: failure.is_transient,
            });
        }
        cx.emit(ServerSessionEvent::ConnectionStateChanged);
        cx.notify();
    }

    /// A sign-in waits for its next one-time code. The status line names the machine, which
    /// can be a bastion or the left server.
    pub(crate) fn show_code_wait(
        &mut self,
        link: Link,
        entry_id: &str,
        wait: Duration,
        cx: &mut Context<Self>,
    ) {
        if link == Link::Session {
            self.code_wait_until = Some(Instant::now() + wait);
            // The countdown.
            cx.spawn(async move |this, cx| {
                for _ in 0..=wait.as_secs() {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            })
            .detach();
        }
        let host = self.hop_identity(link, entry_id).name;
        cx.emit(ServerSessionEvent::StatusChanged(trf!(
            "{host}: waiting for the next one-time code",
            host = host
        )));
        cx.notify();
    }

    fn code_wait_note(&self) -> Option<String> {
        let left = self
            .code_wait_until?
            .checked_duration_since(Instant::now())?;
        Some(trf!(
            "Waiting for the next one-time code\u{2026} ({seconds} s)",
            seconds = left.as_secs() + 1
        ))
    }

    /// The user pressed Stop on the "Reconnecting" banner.
    fn stop_reconnecting(&mut self, cx: &mut Context<Self>) {
        // A late click: the session is connected again.
        if self.reconnecting.is_none() {
            return;
        }
        // Drops the loop and the connection it is trying.
        self._connect_task = Task::ready(());
        self.fail_open_transfers(STOPPED_BY_USER, cx);
        let failure = ConnectFailure {
            entry_id: self.server_id.clone(),
            message: STOPPED_BY_USER.to_string(),
            is_password_rejected: false,
            is_transient: false,
        };
        self.give_up(failure, cx);
    }

    /// The host may be the target, a jump host or the server in the left pane.
    pub(crate) fn set_old_server_options(
        &self,
        entry_id: &str,
        is_legacy: bool,
        encoding: Option<TextEncoding>,
    ) {
        let peer_route = self.peer.as_ref().map(|peer| &peer.route);
        for route in std::iter::once(&self.route).chain(peer_route) {
            let mut route = route.lock().expect("route mutex");
            set_hop_old_server_options(&mut route, entry_id, is_legacy, encoding);
        }
    }

    /// Turned off, new windows are refused at once. Turned on, it waits for the next connection.
    pub(crate) fn set_x11(&self, display: Option<LocalDisplay>, cx: &mut Context<Self>) {
        let is_off = display.is_none();
        self.route.lock().expect("route mutex").target.forward_x11 = display;
        let Some(connection) = self.connection.clone().filter(|_| is_off) else {
            return;
        };
        cx.spawn(async move |_, _| connection.stop_x11().await)
            .detach();
    }

    /// Leave the error card and let the parked reconnect loop try again with
    /// whatever the route holds now.
    fn retry_connect(&mut self, cx: &mut Context<Self>) {
        self.connect_failure = None;
        self.password_input = None;
        let _ = self.retry_now.try_send(());
        cx.emit(ServerSessionEvent::ConnectionStateChanged);
        cx.notify();
    }

    /// Retry with the password typed on the error card. It goes into the route
    /// only; the vault gets it once it has worked (see `PasswordAccepted`).
    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Some(failure) = &self.connect_failure else {
            return;
        };
        if !failure.is_password_rejected {
            return;
        }
        let entry_id = failure.entry_id.clone();
        let Some(input) = &self.password_input else {
            return;
        };
        let password = Zeroizing::new(input.read(cx).value().to_string());
        if password.is_empty() {
            return;
        }
        if !set_hop_password(
            &mut self.route.lock().expect("route mutex"),
            &entry_id,
            &password,
        ) {
            tracing::warn!(
                entry_id,
                "password typed for a hop that is not on the route"
            );
            return;
        }
        // The route now holds this password, so an older one typed for the
        // same hop is no longer what a successful connect would prove.
        self.passwords_to_save.retain(|(id, _)| *id != entry_id);
        if self.is_saving_password {
            self.passwords_to_save.push((entry_id, password));
        }
        self.retry_connect(cx);
    }

    /// The password field is created here, on the first render that shows the
    /// card, for the same reason as the auth prompt inputs below.
    fn ensure_password_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_wanted = self
            .connect_failure
            .as_ref()
            .is_some_and(|failure| failure.is_password_rejected);
        if !is_wanted || self.password_input.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .tr_placeholder(key!("Password"), window, cx)
        });
        cx.subscribe(&input, |this, _input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_password(cx);
            }
        })
        .detach();
        // A dialog on top (the edit form, a confirm) keeps the keyboard.
        if !window.has_active_dialog(cx) {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
        self.password_input = Some(input);
    }

    /// Detect the remote OS and fetch the shell history in a task of their
    /// own. Awaited in the event loop, a host whose exec never closes (a
    /// forced command, a menu shell on network gear) would hold back every
    /// forward and disconnect event.
    fn probe_host(&mut self, conn: SshConnection, cx: &mut Context<Self>) {
        // With suggestions off, no exec channel is opened for the history.
        let is_suggestions_enabled = Preferences::is_suggestions_enabled(cx);
        self.probe_task = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            if let Some(os) = detect_os(&conn, &executor).await {
                this.update(cx, |session, cx| {
                    session.os = Some(os.clone());
                    cx.emit(ServerSessionEvent::OsDetected(os));
                    cx.notify();
                })
                .ok();
            }
            if !is_suggestions_enabled {
                return;
            }
            let history = fetch_shell_history(&conn, &executor).await;
            if history.is_empty() {
                return;
            }
            this.update(cx, |session, cx| {
                // Kept for the terminal tabs opened later.
                session.shell_history = history.clone();
                for terminal in session.terminals.clone() {
                    terminal.update(cx, |terminal, cx| {
                        if !terminal.is_local {
                            terminal.set_history(history.clone(), cx);
                        }
                    });
                }
            })
            .ok();
        }));
    }

    /// The shell that snippets and `cd` go to: never one on this computer
    /// in a server's tab.
    pub fn shell_handle(&self, cx: &App) -> Option<ShellHandle> {
        self.server_terminal(cx)
            .map(|terminal| terminal.read(cx).shell.clone())
    }

    /// Record what the SSH thread reports about one forward. The state is
    /// always complete, so a missed event heals on the next one.
    fn apply_forward_state(&mut self, id: &str, state: ForwardState, cx: &mut Context<Self>) {
        let Some(forward) = self.forwards.iter_mut().find(|f| f.spec.id == id) else {
            return;
        };
        let is_stopped = matches!(state, ForwardState::Stopped { reason: None });
        // A dropped link stops it too, but then it is still wanted.
        if forward.is_session_only && is_stopped && !forward.is_wanted {
            self.forwards.retain(|forward| forward.spec.id != id);
            cx.notify();
            return;
        }
        forward.state = state;
        if forward.is_bound() {
            forward.bind_tries_left = 0;
        }
        if let Some(delay) = forward.next_bind_retry() {
            tracing::info!(forward = %forward.name, ?delay, "remote port not free yet, trying again");
            let tries_left = forward.bind_tries_left;
            self.retry_forward_later(id.to_string(), tries_left, delay, cx);
            cx.notify();
            return;
        }
        // An auto-start that failed has no other way to reach the user: the
        // popover may well be closed.
        if let Some(reason) = forward.failure() {
            let message = trf!(
                "Port forward '{name}' stopped: {reason}",
                name = forward.name,
                reason = tr_error(reason)
            );
            cx.emit(ServerSessionEvent::Failed(message));
        }
        cx.notify();
    }

    /// Once: every program and every reconnect would say the same again.
    fn tell_x11_failure(&mut self, reason: String, cx: &mut Context<Self>) {
        if self.told_x11_failure.as_ref() == Some(&reason) {
            return;
        }
        cx.emit(ServerSessionEvent::Failed(tr_error(&reason)));
        self.told_x11_failure = Some(reason);
    }

    /// Starts it with the next connection.
    pub(crate) fn want_forward(&mut self, id: &str) {
        for forward in self.forwards.iter_mut().filter(|f| f.spec.id == id) {
            forward.is_wanted = true;
        }
    }

    /// The forwards to start on a new connection.
    fn arm_forwards(&mut self) -> Vec<ForwardSpec> {
        let wanted = self.forwards.iter_mut().filter(|f| f.is_wanted);
        wanted
            .map(|forward| {
                forward.bind_tries_left = match forward.spec.kind {
                    ForwardKind::Remote => REMOTE_BIND_RETRIES.len(),
                    ForwardKind::Local | ForwardKind::Dynamic => 0,
                };
                forward.spec.clone()
            })
            .collect()
    }

    fn retry_forward_later(
        &self,
        id: String,
        tries_left: usize,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        let generation = self.connection_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let start = this.update(cx, |session, _| {
                // Another connection, or the user took over in the meantime.
                let forward = session.forwards.iter().find(|f| f.spec.id == id)?;
                let is_due = session.connection_generation == generation
                    && forward.is_wanted
                    && !forward.is_bound()
                    && forward.bind_tries_left == tries_left;
                let conn = session.connection.clone().filter(|_| is_due)?;
                Some((conn, forward.spec.clone()))
            });
            if let Ok(Some((conn, spec))) = start {
                conn.start_forward(spec).await;
            }
        })
        .detach();
    }

    /// Adopt the host's forwards after the server form saved them. A row the
    /// user deleted or re-pointed is stopped on the live connection first, so a
    /// session never keeps running a spec that no longer exists; it stays
    /// stopped until the user starts it again or the session reconnects.
    pub fn update_forwards(&mut self, saved: Vec<ForwardRuntime>, cx: &mut Context<Self>) {
        let saved = with_session_only(saved, &self.forwards);
        // Stopped whether or not the row looks bound here: a forward started a
        // moment ago is still stopped in this list until its event lands, and
        // skipping it would leave it listening with no row to stop it from.
        let stale: Vec<String> = self
            .forwards
            .iter()
            .filter(|old| !saved.iter().any(|new| is_same_route(&new.spec, &old.spec)))
            .map(|old| old.spec.id.clone())
            .collect();

        let mut next = saved;
        carry_forwards(&mut next, &self.forwards);
        self.forwards = next;
        cx.notify();

        if stale.is_empty() {
            return;
        }
        let Some(conn) = self.connection.clone() else {
            return;
        };
        cx.spawn(async move |_, _| {
            for id in stale {
                conn.stop_forward(id).await;
            }
        })
        .detach();
    }

    /// The route a link connects over and the host it is for. A left server
    /// that is gone falls back to the session's own.
    fn link_target(&self, link: Link) -> (&Arc<Mutex<SshRoute>>, &Connection) {
        match (link, &self.peer) {
            (Link::Peer, Some(peer)) => (&peer.route, &peer.info),
            _ => (&self.route, &self.conn_info),
        }
    }

    pub(crate) fn hop_identity(&self, link: Link, entry_id: &str) -> HopIdentity {
        let (route, target) = self.link_target(link);
        hop_identity(&route.lock().expect("route mutex"), target, entry_id)
    }

    /// Trust a fingerprint for one hop so a later connect over the same
    /// route verifies it silently instead of prompting again.
    pub(crate) fn trust_host_key(&mut self, link: Link, entry_id: &str, fingerprint: &str) {
        let (route, _) = self.link_target(link);
        trust_host_key(
            &mut route.lock().expect("route mutex"),
            entry_id,
            fingerprint,
        );
    }

    fn host_key_prompt_mut(&mut self, link: Link) -> Option<&mut HostKeyPromptState> {
        match link {
            Link::Session => self.host_key_prompt.as_mut(),
            Link::Peer => self.peer.as_mut()?.host_key_prompt.as_mut(),
        }
    }

    fn host_key_prompt(&self, link: Link) -> Option<&HostKeyPromptState> {
        match link {
            Link::Session => self.host_key_prompt.as_ref(),
            Link::Peer => self.peer.as_ref()?.host_key_prompt.as_ref(),
        }
    }

    fn take_host_key_prompt(&mut self, link: Link) -> Option<HostKeyPromptState> {
        match link {
            Link::Session => self.host_key_prompt.take(),
            Link::Peer => self.peer.as_mut()?.host_key_prompt.take(),
        }
    }

    fn auth_prompt(&self, link: Link) -> Option<&AuthPromptState> {
        match link {
            Link::Session => self.auth_prompt.as_ref(),
            Link::Peer => self.peer.as_ref()?.auth_prompt.as_ref(),
        }
    }

    fn auth_prompt_mut(&mut self, link: Link) -> Option<&mut AuthPromptState> {
        match link {
            Link::Session => self.auth_prompt.as_mut(),
            Link::Peer => self.peer.as_mut()?.auth_prompt.as_mut(),
        }
    }

    fn take_auth_prompt(&mut self, link: Link) -> Option<AuthPromptState> {
        match link {
            Link::Session => self.auth_prompt.take(),
            Link::Peer => self.peer.as_mut()?.auth_prompt.take(),
        }
    }

    /// Resolve a link's pending host-key prompt. Accepting resumes the parked
    /// handshake, records the fingerprint on the route, and emits an event so
    /// the vault entry is updated. Rejecting aborts the connection: the
    /// session's own closes the tab, the left server's goes back to LOCAL.
    fn respond_host_key(&mut self, link: Link, accept: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.take_host_key_prompt(link) else {
            return;
        };
        let _ = prompt.reply.send(accept);
        self.connecting_since = Instant::now();
        if accept {
            self.trust_host_key(link, &prompt.entry_id, &prompt.fingerprint);
            cx.emit(ServerSessionEvent::HostKeyAccepted {
                entry_id: prompt.entry_id,
                fingerprint: prompt.fingerprint,
            });
        } else {
            self.abandon_link(link, cx);
        }
        cx.notify();
    }

    /// Resolve a link's pending keyboard-interactive prompt. Submitting sends
    /// one answer per field (in order) and resumes the parked auth; canceling
    /// aborts the connection, as rejecting a host key does.
    fn respond_auth_prompt(&mut self, link: Link, submit: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.take_auth_prompt(link) else {
            return;
        };
        prompt.answer(submit, cx);
        if submit {
            self.connecting_since = Instant::now();
        } else {
            self.abandon_link(link, cx);
        }
        cx.notify();
    }

    /// The user turned a prompt down, so the connection behind it is over.
    fn abandon_link(&mut self, link: Link, cx: &mut Context<Self>) {
        match link {
            Link::Session => cx.emit(ServerSessionEvent::CloseRequested),
            // A link that still asks shows no files, so nothing guards it.
            Link::Peer => self.drop_peer(cx),
        }
    }

    /// A host key question takes the keys to its card and none of its buttons, so
    /// that Enter answers nothing. Once it is gone they go back.
    fn follow_host_key_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asking = [Link::Session, Link::Peer]
            .into_iter()
            .find(|link| self.host_key_prompt(*link).is_some());
        let Some(link) = asking else {
            let Some((card, before)) = self.host_key_focus.take() else {
                return;
            };
            let is_unused = window.focused(cx).is_none() || card.contains_focused(window, cx);
            if let Some(before) = before.filter(|_| is_unused) {
                before.focus(window, cx);
            }
            return;
        };
        // A dialog on top keeps the keyboard; the card gets it once that closes.
        let has_focus = |prompt: &HostKeyPromptState| prompt.card_focus.is_some();
        if self.host_key_prompt(link).is_some_and(has_focus) || window.has_active_dialog(cx) {
            return;
        }
        let card = cx.focus_handle();
        let before = match self.host_key_focus.take() {
            Some((_, before)) => before,
            None => window.focused(cx),
        };
        card.focus(window, cx);
        self.host_key_focus = Some((card.clone(), before));
        if let Some(prompt) = self.host_key_prompt_mut(link) {
            prompt.card_focus = Some(card);
        }
    }

    /// An auth prompt arrives on a connection event pump, which has no
    /// `Window`, so its input entities are created here, on the first render
    /// that shows the prompt. Focus lands on the first field.
    fn ensure_auth_prompt_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for link in [Link::Session, Link::Peer] {
            self.ensure_auth_prompt_inputs_for(link, window, cx);
        }
    }

    fn ensure_auth_prompt_inputs_for(
        &mut self,
        link: Link,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.auth_prompt_mut(link) else {
            return;
        };
        for input in prompt.make_inputs(window, cx) {
            cx.subscribe(&input, move |this, _input, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.respond_auth_prompt(link, true, cx);
                }
            })
            .detach();
        }
    }

    /// The conflict about `local` was answered. Returns false when it was not
    /// the one being asked about, so a late answer does nothing.
    pub fn conflict_resolved(&mut self, local: &Path, cx: &mut Context<Self>) -> bool {
        let asked = self.pending_conflict.front();
        if asked.is_none_or(|(file, _)| file != local) {
            return false;
        }
        self.pending_conflict.pop_front();
        if !self.pending_conflict.is_empty() {
            cx.emit(ServerSessionEvent::ConflictDetected);
        }
        true
    }

    /// The file in the built-in editor, when it has text that is not saved.
    pub fn unsaved_file(&self, cx: &App) -> Option<String> {
        let editor = self.browser.as_ref()?.read(cx).editor()?.read(cx);
        editor.is_changed(cx).then(|| editor.name().to_string())
    }

    /// False when the text could not be written; the editor says why.
    pub fn save_editor(&self, cx: &mut App) -> bool {
        let editor = self.browser.as_ref().and_then(|b| b.read(cx).editor());
        match editor.cloned() {
            Some(editor) => editor.update(cx, |editor, cx| editor.save(cx)),
            None => true,
        }
    }

    pub fn is_editor_file_sent(&self, cx: &App) -> Option<bool> {
        self.browser.as_ref().map_or(Some(true), |browser| {
            browser.read(cx).is_editor_file_sent(cx)
        })
    }

    /// Drop the editor with its unsaved text.
    pub fn discard_editor(&self, cx: &mut App) {
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.close_editor(cx));
        }
    }

    pub fn rescue_editor(&self, cx: &mut App) {
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.rescue_editor(cx));
        }
    }

    /// Edited files that were not uploaded to the host.
    pub fn unsent_edits(&self, cx: &App) -> usize {
        self.browser
            .as_ref()
            .map_or(0, |browser| browser.read(cx).unsent_edits())
    }

    /// The same files, or those kept when the connection was lost.
    pub fn unsent_files(&self, cx: &App) -> Option<UnsentFiles> {
        let kept = self.disconnected.as_ref().map(|state| &state.preserved);
        let (count, path) = match kept {
            Some(kept) => (kept.count, kept.cache_root.clone()),
            None => self.browser.as_ref()?.read(cx).unsent_location()?,
        };
        (count > 0).then(|| UnsentFiles {
            host: self.conn_info.display_name().to_string(),
            count,
            path,
        })
    }

    /// The app quits: keep the transfers that can go on after the next start.
    /// The answers come when the servers are done with the others.
    pub(crate) fn keep_transfers(
        &self,
        cx: &mut Context<Self>,
    ) -> Vec<tokio::sync::oneshot::Receiver<()>> {
        let Some(browser) = &self.browser else {
            return Vec::new();
        };
        browser.update(cx, |browser, cx| browser.keep_transfers(cx))
    }

    /// Nothing else removes the part files of transfers when the tab closes.
    /// The answers come when the servers are done with it.
    fn remove_part_files(&self, cx: &mut Context<Self>) -> Vec<tokio::sync::oneshot::Receiver<()>> {
        let Some(browser) = &self.browser else {
            return Vec::new();
        };
        browser.update(cx, |browser, _| browser.forget_transfers())
    }

    /// The part files on the servers go while the tab is closed already.
    fn close_connections_after(
        &self,
        part_files: Vec<tokio::sync::oneshot::Receiver<()>>,
        cx: &mut Context<Self>,
    ) {
        if part_files.is_empty() {
            return;
        }
        let peer = self.peer.as_ref().and_then(|peer| peer.connection.clone());
        let connections = (self.connection.clone(), peer);
        let timeout = cx.background_executor().timer(PART_FILES_TIMEOUT);
        cx.background_spawn(async move {
            futures::future::select(futures::future::join_all(part_files), timeout).await;
            drop(connections);
        })
        .detach();
    }

    pub fn cleanup_before_close(&mut self, cx: &mut Context<Self>) {
        let part_files = self.remove_part_files(cx);
        self.close_connections_after(part_files, cx);
        if let Some(browser) = &self.browser {
            let preserved = browser.update(cx, |b, cx| b.cleanup_on_disconnect(cx));
            if preserved.count > 0 {
                tracing::info!(
                    count = preserved.count,
                    path = %preserved.cache_root.display(),
                    "tab closed with unsaved files preserved"
                );
            }
        }
    }

    fn is_first_connect_running(&self) -> bool {
        self.connection.is_some() && self.terminals.is_empty() && self.connect_failure.is_none()
    }

    fn has_running_clock(&self) -> bool {
        self.has_running_transfer() || self.is_first_connect_running()
    }

    /// Spawn a 1 s repaint loop so elapsed-time labels advance while transfers
    /// or the first connect run. Self-terminates once nothing remains.
    fn ensure_tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking || !self.has_running_clock() {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(1000))
                .await;
            let keep_going = this
                .update(cx, |s, cx| {
                    if !s.has_running_clock() {
                        s.ticking = false;
                        false
                    } else {
                        cx.notify();
                        true
                    }
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        })
        .detach();
    }
}

impl ServerSession {
    /// Move the keys from the terminal to the file panes, or back. This is the
    /// only way into the file panes without the mouse: the terminal takes Tab.
    pub fn toggle_files_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal_view) = self.active_terminal() else {
            return;
        };
        // Shows why the files are not there yet.
        let Some(browser) = &self.browser else {
            self.show_file_panes(cx);
            return;
        };
        // Both are covered by the "connection lost" overlay.
        if self.disconnected.is_some() {
            return;
        }
        if browser.read(cx).has_focus(window, cx) {
            terminal_view.focus_handle(cx).focus(window, cx);
        } else {
            browser.update(cx, |browser, cx| browser.focus_files(window, cx));
            self.show_file_panes(cx);
        }
    }

    /// Bring the keys to the left file pane, whatever it shows. Used when
    /// its source was just chosen, so the keys end up in the new file list.
    pub fn focus_left_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = &self.browser else { return };
        // Covered by the "connection lost" overlay.
        if self.disconnected.is_some() {
            return;
        }
        browser.update(cx, |browser, cx| browser.focus_left(window, cx));
        // A source was just chosen for the second pane, so it must be seen.
        if !Preferences::is_second_pane_shown(cx) {
            Preferences::update(cx, |prefs| prefs.is_second_pane_shown = true);
            self.repaint_files(cx);
        }
        self.show_file_panes(cx);
    }

    /// Show the files and give them the keys, now or once they are there.
    pub fn show_files(&mut self, cx: &mut Context<Self>) {
        self.is_files_focus_pending = true;
        self.show_file_panes(cx);
        cx.notify();
    }

    fn focus_files_if_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.files_before_reconnect.take() {
            let had_keys = old.iter().any(|pane| pane.contains_focused(window, cx));
            self.is_files_focus_pending |= had_keys;
        }
        // Not hours later, when a reconnect brings them back.
        if self.sftp_error.is_some() || self.disconnected.is_some() {
            self.is_files_focus_pending = false;
        }
        let Some(browser) = self
            .browser
            .as_ref()
            .filter(|_| self.is_files_focus_pending)
        else {
            return;
        };
        if !window.has_active_dialog(cx) {
            browser.update(cx, |browser, cx| browser.focus_files(window, cx));
            self.is_files_focus_pending = false;
        }
    }

    /// What should hold the keys when this tab comes to the front: its
    /// terminal, or while there is none yet, a field that waits for an
    /// answer. `None` while the session is only connecting.
    pub fn focus_target(&self, cx: &App) -> Option<FocusHandle> {
        let host_key_card = [Link::Session, Link::Peer]
            .into_iter()
            .find_map(|link| self.host_key_prompt(link)?.card_focus.clone());
        if host_key_card.is_some() {
            return host_key_card;
        }
        if let Some(terminal) = self.active_terminal() {
            return Some(terminal.read(cx).focus_handle(cx));
        }
        [Link::Session, Link::Peer]
            .into_iter()
            .filter_map(|link| self.auth_prompt(link))
            .find_map(|prompt| prompt.inputs.first())
            .or(self.password_input.as_ref())
            .map(|input| input.read(cx).focus_handle(cx))
    }

    /// Hidden panes cannot take the keys.
    fn show_file_panes(&mut self, cx: &mut Context<Self>) {
        if self.is_sftp_hidden {
            self.is_sftp_hidden = false;
            cx.notify();
        }
    }
}

/// The error as it came, under its explanation.
fn original_error(message: &str) -> Div {
    div()
        .font_family(flint_theme::mono_font())
        .text_size(rems_from_px(12.))
        .text_color(flint_theme::text_dim())
        .child(message.to_string())
}

impl ServerSession {
    fn explain_failure(&self, message: &str) -> Option<String> {
        // Behind a jump host or a proxy, another machine may be the one that failed.
        let is_direct = {
            let route = self.route.lock().expect("route mutex");
            route.jumps.is_empty() && route.proxy.is_none()
        };
        let address = is_direct.then_some((self.conn_info.host.as_str(), self.conn_info.port));
        explain_connect_error(message, address)
    }

    /// Floats over the panes, so their output stays readable while the link is down.
    fn render_reconnect_banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let attempt = self.reconnecting?;
        let theme = cx.theme();
        let host = self.conn_info.display_name();
        let banner = float_chrome(h_flex())
            .occlude()
            .max_w_full()
            .px(rems_from_px(12.))
            .py(rems_from_px(8.))
            .gap(rems_from_px(8.))
            .items_center()
            .text_size(rems_from_px(12.))
            .child(Spinner::new())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child(
                        self.code_wait_note()
                            .unwrap_or_else(|| trf!("Reconnecting to {host}\u{2026}", host = host)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(flint_theme::muted_gray())
                    .child(trf!(
                        "Attempt {attempt}, stops after {minutes} min",
                        attempt = attempt,
                        minutes = RECONNECT_WINDOW.as_secs() / 60
                    )),
            )
            .child(
                controls::quiet_button("reconnect-now", tr("Try now"))
                    .h(rems_from_px(24.))
                    .flex_none()
                    .on_click(cx.listener(|this, _, _, _| {
                        let _ = this.retry_now.try_send(());
                    })),
            )
            .child(
                Button::new("reconnect-stop")
                    .small()
                    .h(rems_from_px(24.))
                    .flex_none()
                    .ghost()
                    .child(tr("Stop"))
                    .on_click(cx.listener(|this, _, _, cx| this.stop_reconnecting(cx))),
            );
        Some(
            h_flex()
                .absolute()
                .top(rems_from_px(8.))
                .left_0()
                .right_0()
                .px(rems_from_px(8.))
                .justify_center()
                .child(banner)
                .into_any_element(),
        )
    }

    /// The whole tab for a session that never connected: what went wrong and
    /// what to do about it. A rejected password can be retyped in place.
    fn render_connect_failure(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let failure = self.connect_failure.as_ref()?;
        let theme = cx.theme();
        let hop = self.hop_identity(Link::Session, &failure.entry_id);
        let edit_label = if hop.is_jump {
            tr("Edit jump host")
        } else {
            tr("Edit host")
        };
        let entry_id = failure.entry_id.clone();
        let message = failure.message.clone();
        let copied = message.clone();
        let password_input = self
            .password_input
            .as_ref()
            .filter(|_| failure.is_password_rejected);

        let is_password_missing = password_input.is_some()
            && is_hop_password_empty(&self.route.lock().expect("route mutex"), &failure.entry_id);
        let title = if is_password_missing {
            tr("Enter the password").to_string()
        } else {
            trf!(
                "Could not connect to {host}",
                host = self.conn_info.display_name()
            )
        };

        let explanation = if is_password_missing {
            Some(trf!(
                "No password is saved for {user}@{host}.",
                user = hop.username,
                host = hop.host
            ))
        } else {
            self.explain_failure(&message)
        };
        let original =
            (explanation.is_some() && !is_password_missing).then(|| original_error(&message));

        // Fixed width, not max_w: same wrapped-text problem as the host-key
        // card below.
        let mut card = state_card()
            .child(
                h_flex()
                    .gap(rems_from_px(8.))
                    .items_start()
                    .children((!is_password_missing).then(|| {
                        Icon::new(IconName::TriangleAlert)
                            .size(rems_from_px(16.))
                            .mt(rems_from_px(3.))
                            .flex_none()
                            .text_color(theme.danger)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems_from_px(15.))
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(
                        controls::icon_button(
                            "connect-failure-copy",
                            Icon::new(IconName::Copy),
                            false,
                            cx,
                        )
                        // As high as the title.
                        .size(rems_from_px(18.))
                        .tooltip(|window, cx| Tooltip::new(tr("Copy error")).build(window, cx))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .text_color(theme.foreground)
                    .child(explanation.unwrap_or_else(|| capitalize_first(&tr_error(&message)))),
            )
            .children(original);

        if let Some(input) = password_input {
            card = card.child(controls::text_field(input)).child(
                Checkbox::new("connect-failure-save-password")
                    .checked(self.is_saving_password)
                    .label(tr("Save this password"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.is_saving_password = *checked;
                        cx.notify();
                    })),
            );
        }

        let close = controls::quiet_button("connect-failure-close", tr("Close"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ServerSessionEvent::CloseRequested)));
        let edit = controls::quiet_button("connect-failure-edit", edit_label).on_click(
            cx.listener(move |_, _, _, cx| {
                cx.emit(ServerSessionEvent::EditRequested {
                    entry_id: entry_id.clone(),
                });
            }),
        );
        // With the password field up, "Connect" is the retry. A plain retry
        // would only send the rejected password again.
        let retry = if password_input.is_some() {
            controls::primary_button("connect-failure-password", tr("Connect"))
                .on_click(cx.listener(|this, _, _, cx| this.submit_password(cx)))
        } else {
            controls::primary_button("connect-failure-retry", tr("Retry")).on_click(
                cx.listener(|_, _, _, cx| cx.emit(ServerSessionEvent::ReconnectRequested)),
            )
        };
        let actions = controls::dialog_footer(close, edit).child(retry);

        Some(
            div()
                .size_full()
                .p(rems_from_px(16.))
                .flex()
                .items_center()
                .justify_center()
                .child(card.child(actions))
                .into_any_element(),
        )
    }

    fn has_prompt(&self) -> bool {
        [Link::Session, Link::Peer]
            .into_iter()
            .any(|link| self.host_key_prompt(link).is_some() || self.auth_prompt(link).is_some())
    }

    /// Dims what is under a prompt, when there is something.
    fn prompt_overlay(&self, cx: &App) -> Div {
        modal_overlay(if self.active_terminal().is_some() {
            cx.theme().overlay
        } else {
            gpui::transparent_black()
        })
    }

    fn render_connecting(&self, cx: &Context<Self>) -> AnyElement {
        let target = &self.conn_info;
        let line = match (self.code_wait_note(), self.reconnecting) {
            (Some(note), _) => note,
            (None, Some(n)) => trf!("Reconnecting… (attempt {attempt})", attempt = n),
            (None, None) => connecting_line(target, self.connecting_since.elapsed().as_secs()),
        };
        let line = h_flex()
            .gap(rems_from_px(7.))
            .child(Spinner::new().small().color(flint_theme::text_dim()))
            .child(div().min_w_0().child(line));
        let cancel = controls::quiet_button("cancel-connect", tr("Cancel"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ServerSessionEvent::CloseRequested)));
        let icon =
            crate::ui::host_icon::host_icon(self.os.as_deref(), false, cx.theme().background, 40.);
        v_flex()
            .size_full()
            .justify_center()
            .child(controls::placeholder(
                icon,
                trf!("Connecting to {name}\u{2026}", name = target.display_name()),
                line,
                vec![cancel.into_any_element()],
            ))
            .into_any_element()
    }

    fn render_host_key_prompt(&self, link: Link, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.host_key_prompt(link)?;
        let host = self.hop_identity(link, &prompt.entry_id).name_and_address();
        let this = cx.weak_entity();
        let on_answer: AnswerHandler = Rc::new(move |is_accepted, _, cx| {
            this.update(cx, |this, cx| this.respond_host_key(link, is_accepted, cx))
                .ok();
        });
        let card = host_key_card(prompt, host, on_answer, cx);
        Some(self.prompt_overlay(cx).child(card).into_any_element())
    }

    fn render_auth_prompt(&self, link: Link, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.auth_prompt(link)?;
        let hop = self.hop_identity(link, &prompt.entry_id);
        let (_, target) = self.link_target(link);
        let this = cx.weak_entity();
        let on_answer: AnswerHandler = Rc::new(move |is_submitted, _, cx| {
            this.update(cx, |this, cx| {
                this.respond_auth_prompt(link, is_submitted, cx)
            })
            .ok();
        });
        let card = auth_prompt_card(prompt, &hop, target.display_name(), on_answer, cx);
        Some(self.prompt_overlay(cx).child(card).into_any_element())
    }
}

/// Told whether the user went on (`true`) or turned the question down.
pub(crate) type AnswerHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The question about a host key. First contact gets a neutral "verify this
/// fingerprint"; a changed key gets a loud warning since it can mean a
/// man-in-the-middle. `host` names the machine that presented the key: on a
/// jumped session that is often a bastion, not the target.
pub(crate) fn host_key_card(
    prompt: &HostKeyPromptState,
    host: String,
    on_answer: AnswerHandler,
    cx: &App,
) -> AnyElement {
    let answer = |is_accepted: bool| {
        let on_answer = on_answer.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| on_answer(is_accepted, window, cx)
    };
    let theme = cx.theme();
    let mismatch = prompt.stored_fingerprint.is_some();
    let command = fingerprint_command(&prompt.key_type);

    let copy_button = |id: &'static str, tooltip: &'static str, value: String| {
        controls::icon_button(id, Icon::new(IconName::Copy), false, cx)
            .size(rems_from_px(18.))
            .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
            })
    };
    let fingerprint_row = |label: &str, value: String, color: gpui::Hsla, copy: Stateful<Div>| {
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_size(rems_from_px(11.))
                    .text_color(flint_theme::muted_gray())
                    .child(label.to_string()),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_start()
                    .rounded_md()
                    .bg(theme.muted)
                    .font_family(crate::theme::mono_font())
                    .text_size(rems_from_px(12.))
                    .text_color(color)
                    .child(div().flex_1().min_w_0().child(value))
                    .child(copy),
            )
    };

    let mut card = state_card().when(mismatch, |card| card.border_color(theme.danger));

    if mismatch {
        card = card
            .child(
                div()
                    .text_color(theme.danger)
                    .text_size(rems_from_px(15.))
                    .font_semibold()
                    .child(trf!("Host key for {host} changed", host = host)),
            )
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .text_color(theme.foreground)
                    .child(tr(
                        "The host presented a different key than the one you trusted \
                             before. It may have been reinstalled, or someone may be \
                             intercepting the connection. Do not trust the new key unless \
                             you know why it changed.",
                    )),
            )
            .child(fingerprint_row(
                tr("Previously trusted"),
                prompt.stored_fingerprint.clone().unwrap_or_default(),
                flint_theme::muted_gray(),
                copy_button(
                    "hostkey-copy-old",
                    tr("Copy fingerprint"),
                    prompt.stored_fingerprint.clone().unwrap_or_default(),
                ),
            ))
            .child(fingerprint_row(
                &trf!("Presented now ({key_type})", key_type = prompt.key_type),
                prompt.fingerprint.clone(),
                theme.danger,
                copy_button(
                    "hostkey-copy",
                    tr("Copy fingerprint"),
                    prompt.fingerprint.clone(),
                ),
            ))
            .child(controls::dialog_footer(
                controls::quiet_button("hostkey-reject", tr("Cancel connection"))
                    .on_click(answer(false)),
                controls::danger_action("hostkey-accept", tr("Trust new key"))
                    .on_click(answer(true)),
            ));
    } else {
        card = card
            .child(
                div()
                    .text_size(rems_from_px(15.))
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child(trf!("Verify host key for {host}", host = host)),
            )
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .text_color(theme.foreground)
                    .child(tr(
                        "First connection to this host. Compare this fingerprint \
                             with the one the host reports before you trust it.",
                    )),
            )
            .child(fingerprint_row(
                &trf!("Fingerprint ({key_type})", key_type = prompt.key_type),
                prompt.fingerprint.clone(),
                theme.foreground,
                copy_button(
                    "hostkey-copy",
                    tr("Copy fingerprint"),
                    prompt.fingerprint.clone(),
                ),
            ))
            .child(fingerprint_row(
                tr("To see the host\u{2019}s own fingerprint, run this on it"),
                command.clone(),
                flint_theme::muted_gray(),
                copy_button("hostkey-copy-command", tr("Copy command"), command),
            ))
            .child(controls::dialog_footer(
                controls::quiet_button("hostkey-reject", tr("Cancel")).on_click(answer(false)),
                controls::primary_button("hostkey-accept", tr("Trust and connect"))
                    .on_click(answer(true)),
            ));
    }

    let card = card.on_key_down(move |event: &KeyDownEvent, window, cx| {
        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
            cx.stop_propagation();
            on_answer(false, window, cx);
        }
    });
    match &prompt.card_focus {
        Some(focus) => card.focus_trap("hostkey-card", focus).into_any_element(),
        None => card.into_any_element(),
    }
}

/// A keyboard-interactive challenge (2FA codes, PAM prompts). Field labels
/// and instructions come from the server. `hop` is the machine that asks.
pub(crate) fn auth_prompt_card(
    prompt: &AuthPromptState,
    hop: &HopIdentity,
    target: &str,
    on_answer: AnswerHandler,
    cx: &App,
) -> AnyElement {
    let answer = |is_submitted: bool| {
        let on_answer = on_answer.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| on_answer(is_submitted, window, cx)
    };
    let theme = cx.theme();
    let host = hop.host.clone();
    let username = hop.username.clone();

    let title = if prompt.name.trim().is_empty() {
        trf!("Authentication for {host}", host = host)
    } else {
        prompt.name.trim().to_string()
    };
    let subtitle = if prompt.instructions.trim().is_empty() {
        trf!(
            "{user}@{host} asks for another sign-in step.",
            user = username,
            host = host
        )
    } else {
        prompt.instructions.trim().to_string()
    };

    let mut card = state_card()
        .child(
            div()
                .text_size(rems_from_px(15.))
                .font_semibold()
                .text_color(theme.foreground)
                .child(title),
        )
        .child(
            div()
                .text_size(rems_from_px(13.))
                .text_color(theme.foreground)
                .child(subtitle),
        );

    // Title and instructions come from the server, and a bastion's
    // challenge reads exactly like the target's. Say which machine is
    // asking before the user types a one-time code into it.
    if hop.is_jump {
        card = card.child(
            div()
                .text_size(rems_from_px(11.))
                .text_color(theme.warning)
                .child(trf!(
                    "Asked by jump host {name} ({user}@{host}) on the way to {target}.",
                    name = hop.name,
                    user = username,
                    host = host,
                    target = target,
                )),
        );
    }

    for (ix, field) in prompt.fields.iter().enumerate() {
        let label = field.text.trim().trim_end_matches(':').to_string();
        let mut row = v_flex().gap_1();
        if !label.is_empty() {
            row = row.child(
                div()
                    .text_size(rems_from_px(11.))
                    .text_color(flint_theme::muted_gray())
                    .child(label),
            );
        }
        if let Some(input) = prompt.inputs.get(ix) {
            row = row.child(controls::text_field(input));
        }
        card = card.child(row);
    }

    card = card.child(controls::dialog_footer(
        controls::quiet_button("auth-prompt-cancel", tr("Cancel")).on_click(answer(false)),
        controls::primary_button("auth-prompt-submit", tr("Continue")).on_click(answer(true)),
    ));

    card.into_any_element()
}

/// A dimmed layer over the working area that centres a dialog card and
/// swallows clicks meant for what is under it.
/// A bar with a border on the list's fill: the fill goes under the border too.
fn on_list_fill(bar: AnyElement, is_beside_sidebar: bool) -> Div {
    v_flex()
        .relative()
        .flex_none()
        .child(list_backdrop(is_beside_sidebar))
        .child(bar)
}

pub(crate) fn modal_overlay(color: gpui::Hsla) -> Div {
    div()
        .absolute()
        .inset_0()
        .p(rems_from_px(16.))
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, _| {})
        .on_mouse_down(MouseButton::Right, |_, _, _| {})
}

/// The flat card of a connection state or a prompt over the session, as wide as a dialog
/// where the pane has the room.
fn state_card() -> Div {
    v_flex()
        .p(rems_from_px(16.))
        .w_full()
        .max_w(rems_from_px(480.))
        .bg(flint_theme::pop_surface())
        .rounded(rems_from_px(flint_theme::dialog_radius()))
        .border(rems_from_px(flint_theme::border_width()))
        .border_color(flint_theme::float_border())
        .gap(rems_from_px(10.))
}

/// Look up a hop on a route by its vault entry id. An id that is not on the
/// route falls back to the target, the only hop a direct connection has.
pub(crate) fn hop_identity(route: &SshRoute, target: &Connection, entry_id: &str) -> HopIdentity {
    let Some(hop) = route.hops().find(|hop| hop.entry_id == entry_id) else {
        tracing::warn!(entry_id, "event from a hop that is not on the route");
        return HopIdentity {
            name: target.display_name().to_string(),
            host: target.host.clone(),
            port: target.port,
            username: target.username.clone(),
            is_jump: false,
        };
    };
    HopIdentity {
        name: hop.display_name().to_string(),
        host: hop.host.clone(),
        port: hop.port,
        username: hop.username.clone(),
        is_jump: entry_id != target.id,
    }
}

pub(crate) fn trust_host_key(route: &mut SshRoute, entry_id: &str, fingerprint: &str) {
    let Some(hop) = route.hops_mut().find(|hop| hop.entry_id == entry_id) else {
        tracing::warn!(
            entry_id,
            "trusted a host key for a hop that is not on the route"
        );
        return;
    };
    hop.expected_host_key = Some(fingerprint.to_string());
}

/// Put a new password on one hop of the route. Returns false when the hop is
/// not on it.
pub(crate) fn set_hop_password(
    route: &mut SshRoute,
    entry_id: &str,
    password: &Zeroizing<String>,
) -> bool {
    let Some(hop) = route.hops_mut().find(|hop| hop.entry_id == entry_id) else {
        return false;
    };
    hop.credential = AuthCredential::Password(password.clone());
    true
}

/// `is_legacy` and the text encoding of a host that was edited, for the next connect over this
/// route.
fn set_hop_old_server_options(
    route: &mut SshRoute,
    entry_id: &str,
    is_legacy: bool,
    encoding: Option<TextEncoding>,
) {
    for hop in route.hops_mut().filter(|hop| hop.entry_id == entry_id) {
        hop.is_legacy = is_legacy;
        hop.text_encoding = encoding;
    }
}

/// The hop signs in with a password and none is saved: the server saw an
/// empty one, so there is nothing to call rejected.
fn is_hop_password_empty(route: &SshRoute, entry_id: &str) -> bool {
    route.hops().any(|hop| {
        hop.entry_id == entry_id
            && matches!(&hop.credential, AuthCredential::Password(password) if password.is_empty())
    })
}

/// The saved forwards, and after them the ones only this session knows.
pub fn with_session_only(
    mut saved: Vec<ForwardRuntime>,
    current: &[ForwardRuntime],
) -> Vec<ForwardRuntime> {
    saved.extend(current.iter().filter(|f| f.is_session_only).cloned());
    saved
}

/// Keep the state of forwards that stay the same tunnel, and whether the user
/// started or stopped them. A changed auto-start switch is the newer wish.
pub fn carry_forwards(next: &mut [ForwardRuntime], previous: &[ForwardRuntime]) {
    for forward in next {
        let old = previous
            .iter()
            .find(|old| is_same_route(&forward.spec, &old.spec));
        let Some(old) = old else { continue };
        forward.state = old.state.clone();
        forward.bind_tries_left = old.bind_tries_left;
        forward.is_wanted = match forward.auto_start == old.auto_start {
            true => old.is_wanted,
            false => forward.auto_start || old.is_bound(),
        };
    }
}

/// Two specs describe the same tunnel: only the display name or the
/// auto-start flag may differ.
fn is_same_route(a: &ForwardSpec, b: &ForwardSpec) -> bool {
    a.id == b.id
        && a.kind == b.kind
        && a.bind_address == b.bind_address
        && a.bind_port == b.bind_port
        && a.target_host == b.target_host
        && a.target_port == b.target_port
}

/// Matches the terminal's smallest split, so a wide server panel never hides it.
const MIN_TERMINAL_WIDTH: f32 = 240.;
const HISTORY_CAP: usize = 8;

/// How long the OS probe and the history fetch may each take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Long on purpose: Wi-Fi may need time to come back after a wake, and ending
/// a healthy session loses the user's shell.
const WAKE_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a closed tab keeps its connections for the part files on the servers.
const PART_FILES_TIMEOUT: Duration = Duration::from_secs(3);

/// How long to retry a dropped connection before giving up and showing the
/// permanent "connection lost" modal.
const RECONNECT_WINDOW: Duration = Duration::from_secs(10 * 60);

/// The tries since a link dropped.
#[derive(Default)]
struct ReconnectLadder {
    attempt: u32,
    started_at: Option<Instant>,
}

impl ReconnectLadder {
    /// The wait before the next try: 1, 2, 4, 8, then 15 seconds. `None` once
    /// the window is over.
    fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        let started_at = *self.started_at.get_or_insert(now);
        if now.duration_since(started_at) >= RECONNECT_WINDOW {
            return None;
        }
        self.attempt += 1;
        let seconds = match self.attempt {
            attempt @ 1..=4 => 1 << (attempt - 1),
            _ => 15,
        };
        Some(Duration::from_secs(seconds))
    }

    /// Short waits and a full window again. The try that runs now counts as
    /// the first.
    fn restart(&mut self) {
        self.attempt = 1;
        self.started_at = None;
    }
}

/// After a drop the server may hold a `-R` port until it notices, so a bind
/// that failed right after a connect is tried again after these seconds.
const REMOTE_BIND_RETRIES: [u64; 4] = [2, 5, 15, 30];

impl ServerSession {
    fn on_server_panel_event(
        &mut self,
        _: Entity<ServerPanel>,
        event: &ServerPanelEvent,
        cx: &mut Context<Self>,
    ) {
        let ServerPanelEvent::RunSnippet(id) = event;
        // The keys go back to the terminal, where the snippet runs.
        self.is_terminal_focus_pending = true;
        cx.emit(ServerSessionEvent::RunSnippet(*id));
        cx.notify();
    }

    /// The browser, or while SFTP is opening or after it failed, why it is not there.
    fn render_files(&self, cx: &Context<Self>) -> AnyElement {
        if let (Some(browser), None) = (&self.browser, &self.sftp_error) {
            return browser
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element();
        }
        let muted = flint_theme::muted_gray();
        v_flex()
            .size_full()
            .gap(rems_from_px(8.))
            .items_center()
            .justify_center()
            .text_size(rems_from_px(13.))
            .text_color(muted)
            .map(|el| match &self.sftp_error {
                Some(message) => el.child(message.clone()).child(
                    controls::quiet_button("sftp-retry", tr("Try again"))
                        .on_click(cx.listener(|this, _, _, cx| this.retry_sftp(cx))),
                ),
                None => el
                    .child(Spinner::new().color(muted))
                    .child(tr("Opening SFTP\u{2026}")),
            })
            .into_any_element()
    }

    fn render_server_panel(&self, cx: &App) -> Option<AnyElement> {
        if !Preferences::is_server_panel_shown(cx) || self.terminals.is_empty() {
            return None;
        }
        // Redrawn on its own ticks, not on every terminal frame.
        let style = StyleRefinement::default().size_full();
        Some(
            div()
                .relative()
                .flex_shrink(1.)
                .min_w(rems_from_px(crate::preferences::MIN_SERVER_PANEL_WIDTH))
                .h_full()
                .w(rems_from_px(Preferences::server_panel_width(cx)))
                .child(self.server_panel.clone().cached(style))
                .child(resize_edge(ResizeEdge::ServerPanel))
                .into_any_element(),
        )
    }
}

impl Render for ServerSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.is_local {
            self.focus_terminal_if_pending(window, cx);
            return self.render_local(cx);
        }
        self.ensure_auth_prompt_inputs(window, cx);
        self.ensure_password_input(window, cx);
        self.focus_terminal_if_pending(window, cx);
        self.focus_files_if_pending(window, cx);
        self.follow_host_key_focus(window, cx);
        let failure_card = self.render_connect_failure(cx);
        let server_panel = self.render_server_panel(cx);
        let is_beside_sidebar = Preferences::is_sidebar_beside_tabs(cx);
        // A connected session paints each of its panes; the other states sit on the list's fill.
        let has_own_panes = self.active_terminal().is_some();
        let theme = cx.theme();

        let content: AnyElement = if let Some(terminal_view) = self.active_terminal() {
            let terminal_block = self.render_terminal_block(terminal_view, cx);
            // Only stacked under each other do the files touch the sidebar.
            let are_files_beside_sidebar =
                is_beside_sidebar && Preferences::terminal_position(cx) == TerminalPosition::Below;
            // Cached: terminal output redraws the session many times a second,
            // and the file panes have not changed.
            let files_block = v_flex()
                .relative()
                .size_full()
                .overflow_hidden()
                .child(list_backdrop(are_files_beside_sidebar))
                .child(div().flex_1().min_h_0().child(self.render_files(cx)))
                .children(self.render_transfer_strip(cx));

            // The initial sizes only set the ratio: the panels are scaled to
            // fill whatever room there is. With the file panes hidden the
            // terminal is the whole tab.
            let ui_scale = crate::theme::rem_scale(cx);
            let panes = if self.is_sftp_hidden {
                terminal_block.into_any_element()
            } else {
                match Preferences::terminal_position(cx) {
                    TerminalPosition::Below => v_resizable("sftp-terminal-split")
                        .with_state(&self.split_state)
                        .child(
                            resizable_panel()
                                .size(px(400.))
                                .size_range(px(120.) * ui_scale..Pixels::MAX)
                                .child(files_block),
                        )
                        .child(
                            resizable_panel()
                                .size(px(400.))
                                .size_range(px(120.) * ui_scale..Pixels::MAX)
                                .child(terminal_block),
                        )
                        .into_any_element(),
                    // The terminal gets the larger part: it wants long lines.
                    TerminalPosition::Beside => h_resizable("terminal-sftp-split")
                        .with_state(&self.split_state_beside)
                        .child(
                            resizable_panel()
                                .size(px(600.))
                                .size_range(px(240.) * ui_scale..Pixels::MAX)
                                .child(terminal_block),
                        )
                        .child(
                            resizable_panel()
                                .size(px(400.))
                                .size_range(px(240.) * ui_scale..Pixels::MAX)
                                .child(files_block),
                        )
                        .into_any_element(),
                }
            };
            let split = v_flex()
                .size_full()
                .child(
                    h_flex()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .on_drag_move(cx.listener(|_, event: &DragMoveEvent<ResizeEdge>, _, cx| {
                            if *event.drag(cx) != ResizeEdge::ServerPanel {
                                return;
                            }
                            // The panel ends at the row's right edge.
                            let width = (event.bounds.right() - event.event.position.x).min(
                                event.bounds.size.width
                                    - px(MIN_TERMINAL_WIDTH) * crate::theme::rem_scale(cx),
                            );
                            ResizeEdge::ServerPanel.set_width(f32::from(width), cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(rems_from_px(MIN_TERMINAL_WIDTH))
                                .h_full()
                                .overflow_hidden()
                                .child(panes),
                        )
                        .children(server_panel)
                        .children(self.render_reconnect_banner(cx)),
                )
                .children(
                    self.render_status_bar(cx)
                        .map(|bar| on_list_fill(bar, is_beside_sidebar)),
                );

            if let Some(ref info) = self.disconnected {
                let host = info.host.clone();
                // Written for a session that was open, unlike the explanation.
                let explanation = (info.reason != CONNECTION_CLOSED)
                    .then(|| self.explain_failure(&info.reason))
                    .flatten();
                let original = explanation.is_some().then(|| original_error(&info.reason));
                let reason =
                    explanation.unwrap_or_else(|| capitalize_first(&tr_error(&info.reason)));
                let preserved_count = info.preserved.count;
                let cache_path = info.preserved.cache_root.to_string_lossy().into_owned();
                div()
                    .relative()
                    .size_full()
                    .child(split)
                    .child(
                        modal_overlay(theme.overlay).child(
                            state_card()
                                .child(
                                    div()
                                        .text_color(theme.danger)
                                        .text_size(rems_from_px(15.))
                                        .font_semibold()
                                        .child(trf!("Connection to {name} lost", name = host)),
                                )
                                .child(
                                    div()
                                        .text_size(rems_from_px(13.))
                                        .text_color(theme.foreground)
                                        .child(reason),
                                )
                                .children(original)
                                .when(preserved_count > 0, |el| {
                                    el.child(
                                        div()
                                            .text_size(rems_from_px(13.))
                                            .text_color(theme.warning)
                                            .child(preserved_files_note(
                                                preserved_count,
                                                &cache_path,
                                            )),
                                    )
                                })
                                .child(controls::dialog_footer(
                                    controls::quiet_button("close-disconnect", tr("Close"))
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(ServerSessionEvent::CloseRequested);
                                        })),
                                    controls::primary_button(
                                        "reconnect-disconnect",
                                        tr("Reconnect"),
                                    )
                                    .on_click(cx.listener(
                                        |_, _, _, cx| {
                                            cx.emit(ServerSessionEvent::ReconnectRequested);
                                        },
                                    )),
                                )),
                        ),
                    )
                    .into_any_element()
            } else {
                split.into_any_element()
            }
        } else if self.has_prompt() {
            // The prompt stands alone, not over "Connecting".
            div().into_any_element()
        } else if let Some(card) = failure_card {
            card
        } else {
            self.render_connecting(cx)
        };

        div()
            .relative()
            .size_full()
            .when(!has_own_panes, |el| {
                el.child(list_backdrop(is_beside_sidebar))
            })
            .child(content)
            .when_some(
                self.render_host_key_prompt(Link::Session, cx),
                |el, prompt| el.child(prompt),
            )
            .when_some(self.render_auth_prompt(Link::Session, cx), |el, prompt| {
                el.child(prompt)
            })
            .when_some(self.render_host_key_prompt(Link::Peer, cx), |el, prompt| {
                el.child(prompt)
            })
            .when_some(self.render_auth_prompt(Link::Peer, cx), |el, prompt| {
                el.child(prompt)
            })
            .when_some(self.render_tasks_popover(cx), |el, pop| el.child(pop))
            .when_some(self.render_forwards_popover(cx), |el, pop| el.child(pop))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_encoding::find_encoding;

    #[test]
    fn the_terminal_folder_is_a_path_or_a_reason() {
        let path = |folder, home| terminal_folder_path(folder, "bob", home);
        let in_home = |user: &str, rest: &str| ShellFolder::InHome {
            user: user.into(),
            rest: rest.into(),
        };
        let home = Some("/home/bob");
        let ok = |text: &str| Ok(text.to_string());
        assert_eq!(path(ShellFolder::Path("/etc".into()), None), ok("/etc"));
        assert_eq!(path(in_home("bob", ""), home), ok("/home/bob"));
        assert_eq!(path(in_home("bob", "/a b"), home), ok("/home/bob/a b"));
        assert_eq!(path(in_home("bob", "/x"), Some("/")), ok("/x"));
        assert_eq!(path(in_home("bob", ""), Some("/")), ok("/"));
        assert!(path(in_home("bob", ""), None).is_err());
        // After `sudo -i` the tilde is another folder.
        assert!(path(in_home("root", "/x"), home)
            .unwrap_err()
            .contains("root"));
        let other = path(ShellFolder::OtherHost("db".into()), home);
        assert!(other.unwrap_err().contains("db"));
        assert!(path(ShellFolder::Unknown, home).is_err());
    }

    #[test]
    fn cd_is_typed_only_into_a_shell_of_this_host() {
        let here = ShellFolder::Path("/srv".into());
        let other = ShellFolder::OtherHost("db".into());
        assert_eq!(cd_refusal(&here, None, false), None);
        assert!(cd_refusal(&here, None, true).is_some(), "vim has the keys");
        assert!(cd_refusal(&other, None, false).unwrap().contains("db"));

        let pane = |is_busy, is_on_other_host| TmuxPane {
            is_busy,
            is_on_other_host,
            folder: "/srv".into(),
        };
        // tmux itself is on the alternate screen; what it tells of the pane counts.
        assert_eq!(cd_refusal(&other, Some(&pane(false, false)), true), None);
        assert!(cd_refusal(&here, Some(&pane(true, false)), true).is_some());
        assert!(cd_refusal(&here, Some(&pane(false, true)), true).is_some());
        assert!(cd_refusal(&here, None, true).is_some(), "tmux did not say");
    }

    #[test]
    fn a_snippet_meets_a_password_prompt_or_a_program() {
        let program = Some(SnippetObstacle::FullScreenProgram);
        let password = Some(SnippetObstacle::PasswordPrompt);
        assert_eq!(snippet_obstacle(None, false, false), None);
        assert_eq!(snippet_obstacle(None, true, false), program);
        assert_eq!(snippet_obstacle(None, false, true), password);
        // tmux itself is on the alternate screen; what it tells of the pane counts.
        assert_eq!(snippet_obstacle(Some(false), true, false), None);
        assert_eq!(snippet_obstacle(Some(true), true, false), program);
        // A yes to the program must not let a script into a password.
        assert_eq!(snippet_obstacle(Some(true), true, true), password);
    }

    #[test]
    fn unseen_output_counts_only_while_hidden_and_clears_on_show() {
        let mut unseen = UnseenOutput::default();
        assert!(!unseen.note_output(), "never shown: the connect burst");

        unseen.set_shown(true);
        assert!(!unseen.note_output(), "on screen");

        unseen.set_shown(false);
        assert!(unseen.note_output());
        assert!(!unseen.note_output(), "told once");
        assert!(unseen.has_unseen);

        unseen.set_shown(true);
        assert!(!unseen.has_unseen);
    }

    fn hop(entry_id: &str) -> crate::ssh::SshHop {
        crate::ssh::SshHop {
            totp: None,
            forward_agent: false,
            forward_x11: None,
            is_legacy: false,
            text_encoding: None,
            entry_id: entry_id.to_string(),
            label: entry_id.to_string(),
            host: format!("{entry_id}.internal"),
            port: 22,
            username: "deploy".to_string(),
            credential: AuthCredential::Agent,
            expected_host_key: None,
        }
    }

    fn identity(is_jump: bool) -> HopIdentity {
        HopIdentity {
            name: "bastion".to_string(),
            host: "box".to_string(),
            port: 2222,
            username: "deploy".to_string(),
            is_jump,
        }
    }

    #[test]
    fn a_host_key_is_shown_with_the_name_and_the_address() {
        let hop = identity(false);
        assert_eq!(hop.name_and_address(), "bastion (box:2222)");
        let jump = identity(true);
        assert_eq!(jump.name_and_address(), "jump host bastion (box:2222)");
        // One without a name of its own is called by its address.
        let unnamed = HopIdentity {
            name: "::1".to_string(),
            host: "::1".to_string(),
            ..identity(false)
        };
        assert_eq!(unnamed.name_and_address(), "[::1]:2222");
    }

    #[test]
    fn saving_the_host_keeps_the_forwards_of_this_session() {
        let forward = |id: &str, is_session_only| ForwardRuntime {
            spec: ForwardSpec {
                id: id.to_string(),
                kind: crate::connection::ForwardKind::Local,
                bind_address: "127.0.0.1".to_string(),
                bind_port: 3000,
                target_host: "127.0.0.1".to_string(),
                target_port: 3000,
            },
            name: id.to_string(),
            auto_start: false,
            is_session_only,
            state: ForwardState::Bound {
                bound_port: 3000,
                active: 1,
            },
            is_wanted: is_session_only,
            bind_tries_left: 0,
        };
        let current = [forward("deleted", false), forward("from the tools", true)];
        let next = with_session_only(vec![forward("saved", false)], &current);
        let ids: Vec<_> = next.iter().map(|f| f.spec.id.as_str()).collect();
        assert_eq!(ids, ["saved", "from the tools"]);
        assert!(next[1].is_bound());
    }

    #[test]
    fn connect_errors_are_explained_on_every_system() {
        let explain = |message: &str| {
            explain_connect_error(message, Some(("web.example", 2299))).unwrap_or_default()
        };
        for (message, expected) in [
            ("Connection refused (os error 61)", "refused"),
            ("Connection refused (os error 111)", "refused"),
            ("Verbindung verweigert (os error 10061)", "refused"),
            ("Timed out after 10s", "did not answer on port 2299"),
            ("Operation timed out (os error 60)", "did not answer"),
            ("(os error 10060)", "did not answer"),
            (
                "Failed to lookup address information: nodename nor servname provided",
                "web.example was not found",
            ),
            ("No such host is known. (os error 11001)", "was not found"),
            ("No route to host (os error 65)", "no network route"),
            ("Network is unreachable (os error 101)", "no network route"),
            ("Connection reset by peer (os error 104)", "closed"),
            (CONNECTION_CLOSED, "closed"),
            ("SSH handshake timed out after 30s", "as an SSH server"),
        ] {
            let sentence = explain(message);
            assert!(sentence.contains(expected), "{message}: {sentence}");
        }
        for message in [
            "Password rejected for root@web",
            "SSH agent unavailable: Connection refused (os error 61)",
            "Authentication timed out after 30s",
            "No common key algorithm",
        ] {
            assert_eq!(explain(message), "", "{message}");
        }
    }

    #[test]
    fn an_error_behind_a_jump_host_or_proxy_names_no_address() {
        let sentence = explain_connect_error("SOCKS5 proxy: connection refused", None).unwrap();
        assert!(sentence.starts_with("The other side refused the connection."));
    }

    #[test]
    fn failure_message_drops_the_prefix_the_title_already_shows() {
        let error = AuthError::ConnectionFailed("connection refused".to_string());
        assert_eq!(
            failure_message(&error, &identity(false)),
            "Connection refused"
        );
    }

    #[test]
    fn failure_message_says_whose_password_was_rejected() {
        assert_eq!(
            failure_message(&AuthError::WrongPassword, &identity(false)),
            "Password rejected for deploy@box"
        );
    }

    #[test]
    fn failure_message_names_the_jump_host() {
        assert_eq!(
            failure_message(&AuthError::AgentNoKeys, &identity(true)),
            "Jump host bastion: The SSH agent holds no keys"
        );
    }

    #[test]
    fn connect_time_is_shown_only_for_an_unattended_first_connect() {
        let elapsed = Duration::from_millis(380);
        assert_eq!(shown_connect_time(elapsed, false, false), Some(elapsed));
        assert_eq!(shown_connect_time(elapsed, true, false), None);
        assert_eq!(shown_connect_time(elapsed, false, true), None);
    }

    #[test]
    fn connecting_tells_the_address_and_the_seconds() {
        let target = |name: &str, host: &str, port| Connection {
            id: String::new(),
            name: name.into(),
            host: host.into(),
            port,
            username: "root".into(),
        };
        let web = target("web-1", "10.0.1.11", 22);
        assert_eq!(connecting_line(&web, 6), "10.0.1.11 \u{b7} 6 s");
        assert_eq!(connecting_line(&target("", "::1", 2222), 0), "[::1]:2222");
    }

    #[test]
    fn the_fingerprint_command_reads_the_key_that_was_shown() {
        for (key_type, file) in [
            ("ssh-ed25519", "ssh_host_ed25519_key.pub"),
            ("ecdsa-sha2-nistp256", "ssh_host_ecdsa_key.pub"),
            ("rsa-sha2-512", "ssh_host_rsa_key.pub"),
        ] {
            assert!(fingerprint_command(key_type).ends_with(file), "{key_type}");
        }
    }

    #[test]
    fn connect_time_message_uses_milliseconds_then_seconds() {
        assert_eq!(
            connect_time_message("prod-db", Duration::from_millis(380)),
            "Connected to prod-db in 380 ms"
        );
        assert_eq!(
            connect_time_message("prod-db", Duration::from_millis(9_999)),
            "Connected to prod-db in 9999 ms"
        );
        assert_eq!(
            connect_time_message("prod-db", Duration::from_millis(12_340)),
            "Connected to prod-db in 12.3 s"
        );
    }

    #[test]
    fn preserved_files_note_counts_one_file_and_many() {
        assert_eq!(
            preserved_files_note(1, "/cache/prod"),
            "1 file with unsaved changes kept in /cache/prod"
        );
        assert_eq!(
            preserved_files_note(3, "/cache/prod"),
            "3 files with unsaved changes kept in /cache/prod"
        );
    }

    #[cfg(unix)]
    #[test]
    fn os_script_runs_under_sh_and_prints_a_label() {
        let command = crate::server_stats::command_for(OS_SCRIPT);
        let output = std::process::Command::new("sh")
            .args(["-c", &command])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&output.stdout).trim().is_empty());
    }

    #[test]
    fn a_dropped_link_is_retried_for_ten_minutes() {
        let dropped_at = Instant::now();
        let after = |seconds| dropped_at + Duration::from_secs(seconds);
        let mut ladder = ReconnectLadder::default();
        let delays: Vec<_> = (0..7)
            .map(|second| ladder.next_delay(after(second)).unwrap().as_secs())
            .collect();
        assert_eq!(delays, [1, 2, 4, 8, 15, 15, 15]);
        assert_eq!(ladder.attempt, 7);
        assert!(ladder.next_delay(after(599)).is_some());
        assert!(ladder.next_delay(after(600)).is_none());

        // A nudge opens a new window, counted from the next failure.
        ladder.restart();
        assert_eq!(ladder.next_delay(after(9000)), Some(Duration::from_secs(2)));
        assert!(ladder.next_delay(after(9599)).is_some());
        assert!(ladder.next_delay(after(9600)).is_none());
    }

    #[test]
    fn attempts_that_only_fail_fast_stay_bounded() {
        let mut now = Instant::now();
        let mut ladder = ReconnectLadder::default();
        while let Some(delay) = ladder.next_delay(now) {
            now += delay;
        }
        assert_eq!(ladder.attempt, 43);
    }

    fn forward(id: &str, kind: ForwardKind, auto_start: bool) -> ForwardRuntime {
        ForwardRuntime {
            spec: ForwardSpec {
                id: id.to_string(),
                kind,
                bind_address: "127.0.0.1".to_string(),
                bind_port: 8080,
                target_host: "db".to_string(),
                target_port: 5432,
            },
            name: id.to_string(),
            auto_start,
            is_session_only: false,
            state: ForwardState::Stopped { reason: None },
            is_wanted: auto_start,
            bind_tries_left: 0,
        }
    }

    #[test]
    fn a_hand_started_or_stopped_forward_stays_that_way() {
        let mut started = forward("a", ForwardKind::Local, false);
        started.is_wanted = true;
        let mut stopped = forward("b", ForwardKind::Local, true);
        stopped.is_wanted = false;
        let previous = [started, stopped];

        let mut next = [
            forward("a", ForwardKind::Local, false),
            forward("b", ForwardKind::Local, true),
            forward("c", ForwardKind::Local, true),
        ];
        carry_forwards(&mut next, &previous);
        assert_eq!(next.each_ref().map(|f| f.is_wanted), [true, false, true]);
    }

    #[test]
    fn an_edited_forward_follows_the_edit() {
        let mut previous = forward("a", ForwardKind::Local, false);
        previous.is_wanted = true;

        // Another port is another tunnel.
        let mut next = [forward("a", ForwardKind::Local, false)];
        next[0].spec.bind_port = 9090;
        carry_forwards(&mut next, std::slice::from_ref(&previous));
        assert!(!next[0].is_wanted);

        // Auto-start was switched on for one the user had stopped.
        previous.is_wanted = false;
        let mut next = [forward("a", ForwardKind::Local, true)];
        carry_forwards(&mut next, std::slice::from_ref(&previous));
        assert!(next[0].is_wanted);

        // Switched off, but it runs: it goes on until the user stops it.
        let mut running = forward("a", ForwardKind::Local, true);
        running.state = ForwardState::Bound {
            bound_port: 8080,
            active: 0,
        };
        let mut next = [forward("a", ForwardKind::Local, false)];
        carry_forwards(&mut next, &[running]);
        assert!(next[0].is_wanted && next[0].is_bound());
    }

    #[test]
    fn a_failed_remote_bind_is_tried_again_a_few_times() {
        let mut remote = forward("a", ForwardKind::Remote, true);
        remote.bind_tries_left = REMOTE_BIND_RETRIES.len();
        assert_eq!(remote.next_bind_retry(), None, "stopped on request");

        remote.state = ForwardState::Stopped {
            reason: Some("port in use".to_string()),
        };
        let delays: Vec<_> = std::iter::from_fn(|| remote.next_bind_retry())
            .map(|delay| delay.as_secs())
            .collect();
        assert_eq!(delays, REMOTE_BIND_RETRIES);

        remote.bind_tries_left = 1;
        remote.is_wanted = false;
        assert_eq!(remote.next_bind_retry(), None, "the user stopped it");
    }

    #[test]
    fn finish_within_gives_the_result_or_none_when_the_limit_ends_first() {
        use std::future::{pending, ready};

        let finished = futures::executor::block_on(finish_within(ready(7), pending::<()>()));
        assert_eq!(finished, Some(7));

        let timed_out = futures::executor::block_on(finish_within(pending::<u8>(), ready(())));
        assert_eq!(timed_out, None);
    }

    #[test]
    fn a_wake_leaves_a_stopped_session_and_unsaved_files_alone() {
        let is_reconnected = |count, is_transient| {
            DisconnectedState {
                host: "web".to_string(),
                preserved: PreservedFiles {
                    count,
                    cache_root: PathBuf::new(),
                },
                reason: String::new(),
                is_transient,
            }
            .is_reconnected_after_wake()
        };
        assert!(is_reconnected(0, true));
        assert!(!is_reconnected(0, false));
        assert!(!is_reconnected(1, true));
    }

    #[test]
    fn capitalize_first_handles_empty_and_non_ascii() {
        assert_eq!(capitalize_first(""), "");
        assert_eq!(capitalize_first("échec"), "Échec");
    }

    #[test]
    fn an_edited_host_is_an_old_server_wherever_it_stands_on_the_route() {
        let mut route = SshRoute {
            jumps: vec![hop("gate"), hop("inner")],
            target: hop("web"),
            proxy: None,
        };
        let koi8 = find_encoding(Some("KOI8-R"));
        assert!(koi8.is_some());
        let mut set = |entry_id, is_legacy, encoding| -> Vec<_> {
            set_hop_old_server_options(&mut route, entry_id, is_legacy, encoding);
            let hops = route.hops();
            hops.map(|hop| (hop.is_legacy, hop.text_encoding)).collect()
        };
        let unset = (false, None);
        assert_eq!(set("gate", true, None), [(true, None), unset, unset]);
        set("web", true, koi8);
        set("gate", false, None);
        assert_eq!(set("other", true, koi8), [unset, unset, (true, koi8)]);
    }

    #[test]
    fn set_hop_password_changes_only_the_named_hop() {
        let mut route = SshRoute {
            jumps: vec![hop("bastion")],
            target: hop("db"),
            proxy: None,
        };
        let password = Zeroizing::new("s3cret".to_string());

        assert!(set_hop_password(&mut route, "bastion", &password));
        assert!(!set_hop_password(&mut route, "elsewhere", &password));

        assert!(matches!(
            &route.jumps[0].credential,
            AuthCredential::Password(p) if p.as_str() == "s3cret"
        ));
        assert!(matches!(route.target.credential, AuthCredential::Agent));

        assert!(!is_hop_password_empty(&route, "bastion"));
        assert!(!is_hop_password_empty(&route, "db"));
        set_hop_password(&mut route, "db", &Zeroizing::new(String::new()));
        assert!(is_hop_password_empty(&route, "db"));
    }
}
