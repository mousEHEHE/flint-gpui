use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    actions, div, px, AnyElement, AnyWindowHandle, App, Context, DragMoveEvent, Entity, EntityId,
    FocusHandle, Focusable, ModifiersChangedEvent, MouseMoveEvent, PlatformInput, ScrollHandle,
    StyleRefinement, SystemNotification, Task, WeakEntity, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::DialogAction,
    h_flex,
    notification::{Notification, NotificationType},
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::connection::Connection;
use crate::core_errors::tr_error;
use crate::file_associations::{FileAssociations, SharedFileAssociations};
use crate::i18n::tr;
use crate::open_tabs::OpenTabs;
use crate::preferences::Preferences;
use crate::settings_sync::{self, Decision};
use crate::ssh::{AuthCredential, ForwardState, SshRoute, TransferOutcome};
use crate::ssh_target::{find_saved_host, find_saved_jump_host, SshTarget};
use crate::text_encoding::find_encoding;
use crate::tmux::TmuxStart;
use crate::ui::agent_question::AgentQuestion;
use crate::ui::app_menu::{About, SendFeedback, ShowShortcuts};
use crate::ui::app_picker::{AppPicker, AppPickerEvent};
use crate::ui::auto_lock::{self, AutoLock};
use crate::ui::closed_tabs::ClosedTabs;
use crate::ui::command_palette::{
    CommandPalette, CommandPaletteEvent, PaletteCommand, PaletteFront,
};
use crate::ui::confirm_dialog::{self, Question, UnsavedAnswer};
use crate::ui::controls;
use crate::ui::feedback_view::{FeedbackEvent, FeedbackView};
use crate::ui::files_view::{FilesView, FilesViewEvent, PaneId};
use crate::ui::hidden_hosts;
use crate::ui::host_labels::{self, LabelChange};
use crate::ui::import_view::{ImportView, ImportViewEvent};
use crate::ui::kept_transfers::{kept_note, KeptTransfers};
use crate::ui::name_dialog::{self, NameRequest};
use crate::ui::passphrase_prompt::{PassphrasePromptEvent, PassphrasePromptView};
use crate::ui::server_form::{FormEvent, FormMode, ServerFormView};
use crate::ui::server_session::{
    carry_forwards, connect_time_message, with_session_only, ForwardRuntime, ServerSession,
    ServerSessionEvent, SnippetObstacle, UnsentFiles,
};
use crate::ui::servers_view::{HostScope, ServersView, ServersViewEvent};
use crate::ui::settings::{SettingsSection, SettingsView, SettingsViewEvent};
use crate::ui::sftp_browser::{ReopenedFile, RestorePaths, SftpBrowser, TransferKind};
use crate::ui::shortcut_hints;
use crate::ui::sidebar::{GridRow, HostStatus, Sidebar, SidebarEvent};
use crate::ui::snippet_prompt::{self, SnippetAnswer, SnippetQuestion};
use crate::ui::sync_service::SyncService;
use crate::ui::tasks_popover::TransferBatch;
use crate::ui::terminal_grid::{GridEvent, TerminalGrid, ToggleGrid};
use crate::ui::terminal_tabs::{paused_note, running_work_note, Closing};
use crate::ui::tmux_tabs::OldScreen;
use crate::ui::transfer_conflict::transfer_conflict_dialog;
use crate::ui::update_consent_view::{UpdateConsentEvent, UpdateConsentView};
use crate::ui::update_service::UpdateService;
use crate::ui::update_view::{UpdateView, UpdateViewEvent};
use crate::ui::whats_new_view::{WhatsNewEvent, WhatsNewView};
use crate::ui::window_chrome;
use crate::ui::{dialog_chrome, VaultState, DIALOG_NARROW, DIALOG_WIDE, TOAST_PADDING};
use crate::ui::{rems_from_px, scaled_px};
use crate::ui::{resize_edge, ResizeEdge};
use crate::vault::{AuthMethod, ServerEntry, SettingsState, VaultError, VaultManager};
use crate::x11_forward::LocalDisplay;
use crate::{key, trf, trn};
use flint_core::route::{self, CredentialIssue};
use flint_core::snippet_variables::Template;

mod files_tab;
mod tab_bar;

use tab_bar::{session_status, TabMenu};

actions!(
    app_view,
    [
        ToggleSettings,
        ToggleCommandPalette,
        LockVault,
        NewConnection,
        ToggleFilesFocus,
        GoToTerminalFolder,
        NewTerminal,
        OpenLocalTerminal,
        SplitTerminal,
        JoinTerminals,
        SplitLocalTerminal,
        ToggleSftpPane,
        ToggleSidebar,
        ToggleServerPanel,
        CloseTab,
        NextTab,
        PrevTab,
        NextTerminalTab,
        PrevTerminalTab,
        CloseTerminalTab,
        FocusNextPane,
        FocusPreviousPane,
        ActivateTab1,
        ActivateTab2,
        ActivateTab3,
        ActivateTab4,
        ActivateTab5,
        ActivateTab6,
        ActivateTab7,
        ActivateTab8,
        ActivateTab9,
        Quit,
        IncreaseUiScale,
        DecreaseUiScale,
        ResetUiScale,
        ReopenClosedTab,
        ShowFiles,
    ]
);

pub fn init(cx: &mut App) {
    crate::ui::command_palette::init(cx);
    crate::ui::notes_view::init(cx);
    crate::ui::app_menu::init(cx);

    // A global handler, so it also works on the lock screens.
    cx.on_action(|_: &Quit, cx| {
        tracing::info!("quit from the keyboard");
        cx.quit();
    });
    cx.on_action(|_: &IncreaseUiScale, cx| crate::theme::step_ui_scale(true, cx));
    cx.on_action(|_: &DecreaseUiScale, cx| crate::theme::step_ui_scale(false, cx));
    cx.on_action(|_: &ResetUiScale, cx| crate::theme::set_ui_scale(None, cx));
}

/// The terminal and the server panel at their smallest, so a wide sidebar
/// never hides them.
const MIN_CARD_WIDTH: f32 = 520.;
/// How long after an unlock the "Check for updates?" question waits.
const UPDATE_QUESTION_DELAY: std::time::Duration = std::time::Duration::from_millis(600);
/// How long small vault changes, like the last folder of a host, wait before
/// they are written. Folder changes come in bursts.
const VAULT_SAVE_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

const UNSAVED_SETTINGS: &str =
    key!("This snippet or proxy has changes that are not saved. They will be lost.");

/// Tags the "Deleted · Undo" toast, one per delete.
struct HostDeleteToast;

/// Tags the "Settings changed on …" banner, so a newer version replaces it.
struct SyncedSettingsToast;

/// What a connect that may first ask for a key passphrase is for.
#[derive(Clone)]
enum ConnectIntent {
    /// Open the host in a tab of its own.
    OpenTab,
    /// Show the host's files in the left pane of this session.
    AttachLeft(WeakEntity<ServerSession>),
    /// Show them in this pane of the SFTP tab.
    FilesPane(PaneId),
}

pub struct AppView {
    focus_handle: FocusHandle,
    /// The tab the keys were last given to. When another tab comes to the
    /// front, `focus_front_tab_if_changed` moves them there.
    focused_tab: Option<EntityId>,
    /// Waits out `shortcut_hints::SHOW_DELAY` while the modifier is held.
    hint_task: Option<Task<()>>,
    /// Writes the vault once small changes stop coming, see `save_vault_soon`.
    vault_save_task: Option<Task<()>>,
    vault_state: Entity<VaultState>,
    servers_view: Entity<ServersView>,
    sidebar: Entity<Sidebar>,
    /// Host and key the open form already warned about; see
    /// `asks_before_sharing_key`.
    key_share_asked: Option<(Uuid, Uuid)>,
    settings_view: Option<Entity<SettingsView>>,
    command_palette: Option<Entity<CommandPalette>>,
    /// Server id and snippet id. When the matching session emits `Connected`,
    /// the snippet runs on it.
    pending_snippet_for_server: Option<(String, Uuid)>,
    /// Its files get the keys once a question for a passphrase lets it open.
    pending_files_for_server: Option<Uuid>,
    /// (server id, key id): add the key to the host's authorized_keys once it is connected.
    pending_key_for_server: Option<(String, Uuid)>,
    /// A forward to start once this host connects: the host and the forward's id.
    pending_forward: Option<(Uuid, String)>,
    /// Sessions that connected while the vault was locked. Their startup
    /// snippet lives in the vault, so it runs once the vault is open again.
    sessions_owed_startup_snippet: Vec<WeakEntity<ServerSession>>,
    /// Dead sessions that asked for a fresh connection while the vault was
    /// locked (a wake from sleep does this).
    sessions_owed_reconnect: Vec<WeakEntity<ServerSession>>,
    /// By host: the forwards of a session that is being replaced, so the new
    /// one starts those the user had running, and its tmux sessions.
    reconnected: HashMap<Uuid, ReplacedSession>,
    /// An "open with" request that arrived while the vault was locked.
    picker_owed_after_unlock: Option<(String, PathBuf)>,
    /// The tabs of the last run. They need the vault, so they open on the
    /// first unlock; until then the file must not be written over.
    tabs_owed_after_unlock: Option<OpenTabs>,
    auto_lock: AutoLock,
    agent_question: Entity<AgentQuestion>,
    /// Snippets that wait for the user to fill in their variables or to answer a question.
    snippet_runs: VecDeque<SnippetRun>,
    /// The one whose dialog is open.
    asked_snippet_run: Option<SnippetRun>,
    /// The last value of each variable, by snippet and name. They may be
    /// secrets: never written to disk, and gone when the vault locks.
    snippet_values: HashMap<(Uuid, String), String>,
    /// The synced settings version the banner shows, so it is not pushed again.
    offered_settings_version: Option<Uuid>,
    status: String,
    /// The status is a failure: it stays until closed or replaced.
    is_status_error: bool,
    status_clear_task: Option<Task<()>>,
    window_handle: AnyWindowHandle,
    file_associations: SharedFileAssociations,
    pub(crate) tabs: Vec<Entity<ServerSession>>,
    active_tab: usize,
    /// Terminals of several tabs side by side. While it shows, `active_tab` is the tab of its
    /// active tile.
    grid: Entity<TerminalGrid>,
    is_grid_shown: bool,
    /// The palette was opened with "+": a host gets one more terminal.
    is_palette_for_new_tab: bool,
    /// With the tabs along the top the grid is a tab, from its first opening
    /// until it is closed.
    has_grid_tab: bool,
    files_view: Entity<FilesView>,
    /// The SFTP tab is in front. `active_tab` is then past the last tab.
    is_files_shown: bool,
    /// Of the tabs along the top.
    tab_scroll: ScrollHandle,
    tab_menu: Option<TabMenu>,
    closed_tabs: ClosedTabs,
    had_overlay: bool,
}

impl Focusable for AppView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl AppView {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let servers_view = cx.new(|cx| ServersView::new(vault_state.clone(), window, cx));
        let sidebar = cx.new(|cx| Sidebar::new(vault_state.clone(), window, cx));

        cx.observe(&vault_state, |this, vault_state, cx| {
            vault_state.update(cx, |vault_state, cx| {
                if let Some(vault) = vault_state.manager() {
                    cx.default_global::<KeptTransfers>().follow_vault(vault);
                }
            });
            this.follow_renamed_hosts(cx);
            this.follow_host_colors(cx);
        })
        .detach();
        // Runs after an unlock and after a sync round that changed the vault.
        cx.observe_in(&vault_state, window, |this, _, window, cx| {
            this.follow_synced_settings(window, cx)
        })
        .detach();
        // A click should bring flint forward, not just dismiss the banner.
        let (this, handle) = (cx.weak_entity(), window.window_handle());
        cx.on_system_notification_response(move |response, cx| {
            cx.activate(true);
            let this = this.clone();
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.follow_notification(&response.tag, window, cx)
                    })
                })
                .ok();
        });
        // The title bar shows the update mark.
        cx.observe(&UpdateService::global(cx), |_, _, cx| cx.notify())
            .detach();

        cx.subscribe_in(&sidebar, window, |this, _, event, window, cx| {
            let stays = matches!(
                event,
                SidebarEvent::ShowSettingsSection(_)
                    | SidebarEvent::SettingsRequested
                    | SidebarEvent::CloseSettings
                    | SidebarEvent::FeedbackRequested
                    | SidebarEvent::LockRequested
            );
            if stays || !this.is_vault_page_open(cx) {
                this.on_sidebar_event(event, window, cx);
                return;
            }
            // The hosts are listed beside the keys and snippets too.
            let event = event.clone();
            this.leave_settings_for(window, cx, move |this, window, cx| {
                this.on_sidebar_event(&event, window, cx)
            });
        })
        .detach();

        cx.subscribe_in(
            &servers_view,
            window,
            |this, _, event, window, cx| match event {
                ServersViewEvent::OpenServer(summary) => {
                    this.open_server_by_id(summary.id, window, cx)
                }
                ServersViewEvent::QuickConnect(target) => this.quick_connect(target, window, cx),
                ServersViewEvent::OpenLocalTerminal => this.open_local_terminal(window, cx),
                ServersViewEvent::AddServerRequested => {
                    this.show_server_form(FormMode::Add, window, cx)
                }
                ServersViewEvent::ImportRequested => {
                    this.show_import_dialog(window, cx);
                }
                ServersViewEvent::TermiusImportRequested => this.show_termius_import(window, cx),
                ServersViewEvent::EditServerRequested(id) => this.show_edit_form(*id, window, cx),
                ServersViewEvent::DuplicateServerRequested(id) => this.duplicate_server(*id, cx),
                ServersViewEvent::DeleteServersRequested(ids) => {
                    this.delete_hosts(ids.clone(), window, cx)
                }
                ServersViewEvent::ConnectInNewTab(id) => this.connect_in_new_tab(*id, window, cx),
                ServersViewEvent::OpenInSplit(id) => this.open_in_split(*id, window, cx),
                ServersViewEvent::OpenFiles(id) => this.open_files(*id, window, cx),
                ServersViewEvent::ChangeLabels { hosts, change } => {
                    this.change_labels(hosts, change, window, cx)
                }
                ServersViewEvent::RenameGroupRequested(group) => {
                    this.ask_group_name(*group, window, cx)
                }
                ServersViewEvent::ExportKeyRequested { host, key } => {
                    this.add_key_to_host(*host, *key, window, cx)
                }
                ServersViewEvent::ScopeChanged(scope) => {
                    let scope = scope.clone();
                    this.sidebar
                        .update(cx, |sidebar, cx| sidebar.set_scope(scope, cx));
                }
                ServersViewEvent::ToggleSidebar => this.toggle_sidebar(cx),
                ServersViewEvent::OpenCommandPalette => this.toggle_command_palette(window, cx),
                ServersViewEvent::ShowUpdate => this.open_update_mark(window, cx),
            },
        )
        .detach();

        let grid = cx.new(|cx| TerminalGrid::new(window, cx));
        cx.subscribe_in(&grid, window, Self::on_grid_event).detach();
        let files_view = cx.new(|cx| FilesView::new(vault_state.clone(), cx));
        cx.subscribe_in(&files_view, window, Self::on_files_event)
            .detach();

        cx.observe_window_activation(window, |this, window, cx| {
            // The modifier may be let go in another app, out of our sight.
            if !window.is_window_active() {
                this.hint_task = None;
                shortcut_hints::set_shown(false, window, cx);
            }
            // Behind a lock screen this view is not on screen; taking focus
            // here would leave the password field without it.
            if this.is_vault_locked(cx) {
                return;
            }
            if !window.is_window_active() {
                return;
            }
            // A host shared while the user was away shows up when they come back.
            SyncService::global(cx).update(cx, |service, cx| service.refresh_if_stale(cx));
            // A field, a file pane or a dialog that has the keys keeps them.
            // Otherwise they go to the terminal, so that coming back to flint
            // and pasting works without a click first.
            let is_unclaimed = window.focused(cx).is_none() || this.focus_handle.is_focused(window);
            if !is_unclaimed {
                return;
            }
            if this.is_overlay_open(window, cx) || !this.focus_active_terminal(window, cx) {
                this.focus_handle.focus(window, cx);
            }
        })
        .detach();

        // A button pressed by keyboard can be gone after its click (a closed
        // form, a cleared selection). The keys must not go nowhere then.
        cx.on_focus_lost(window, |this, window, cx| {
            if this.is_vault_locked(cx)
                || this.command_palette.is_some()
                || window.has_active_dialog(cx)
            {
                return;
            }
            match &this.settings_view {
                Some(settings) => settings.focus_handle(cx).focus(window, cx),
                None => this.focus_front_tab(window, cx),
            }
        })
        .detach();

        // Sleep takes the network down with the machine, so every open session
        // comes back to a dead link and a backoff timer that was counting down
        // against a network that no longer existed.
        let weak_self = cx.entity().downgrade();
        let window_handle = window.window_handle();
        cx.on_system_wake(move |cx| {
            // The lock first: a session may ask for the vault to reconnect.
            window_handle
                .update(cx, |_, window, cx| {
                    weak_self
                        .update(cx, |this, cx| this.lock_for_sleep(window, cx))
                        .ok();
                })
                .ok();
            weak_self
                .update(cx, |this, cx| this.retry_sessions_after_wake(cx))
                .ok();
        })
        .detach();
        let weak_self = cx.weak_entity();
        cx.on_system_sleep(move |cx| {
            window_handle
                .update(cx, |_, window, cx| {
                    weak_self
                        .update(cx, |this, cx| this.lock_for_sleep(window, cx))
                        .ok();
                })
                .ok();
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(auto_lock::CHECK_INTERVAL)
                .await;
            let checked = this.update_in(cx, |this, window, cx| this.lock_if_due(window, cx));
            if checked.is_err() {
                break;
            }
        })
        .detach();

        // Keys pressed in a dialog do not pass through this view, so its own
        // handler misses them.
        let weak_self = cx.weak_entity();
        let window_handle = window.window_handle();
        App::on_action(cx, move |_: &Quit, cx| {
            let unlocked = weak_self
                .upgrade()
                .filter(|this| !this.read(cx).is_vault_locked(cx));
            let Some(this) = unlocked else {
                cx.propagate();
                return;
            };
            // The window is busy dispatching this action.
            cx.defer(move |cx| {
                let asked = window_handle.update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| this.quit(window, cx))
                });
                // macOS keeps running after its window closed.
                if asked.is_err() {
                    cx.quit();
                }
            });
        });
        let weak_self = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak_self
                .update(cx, |this, cx| {
                    let can_close = this.is_vault_locked(cx) || this.can_quit(window, cx);
                    // macOS keeps running without this view, so no quit would do it.
                    if can_close {
                        this.rescue_editors(cx);
                        this.keep_transfers(cx);
                        this.delete_hidden_hosts(&hidden_hosts::all(cx), cx);
                    }
                    can_close
                })
                .unwrap_or(true)
        });

        cx.on_app_quit(|this, cx| {
            this.rescue_editors(cx);
            let part_files = this.keep_transfers(cx);
            this.delete_hidden_hosts(&hidden_hosts::all(cx), cx);
            this.save_vault_now(cx);
            // gpui waits 200 ms at most (`SHUTDOWN_TIMEOUT`).
            async move {
                futures::future::join_all(part_files).await;
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        Self {
            focus_handle,
            focused_tab: None,
            hint_task: None,
            vault_save_task: None,
            vault_state,
            servers_view,
            sidebar,
            key_share_asked: None,
            settings_view: None,
            command_palette: None,
            pending_snippet_for_server: None,
            pending_files_for_server: None,
            pending_key_for_server: None,
            pending_forward: None,
            sessions_owed_startup_snippet: Vec::new(),
            sessions_owed_reconnect: Vec::new(),
            reconnected: HashMap::new(),
            picker_owed_after_unlock: None,
            tabs_owed_after_unlock: Some(OpenTabs::load()),
            auto_lock: AutoLock::new(cx),
            agent_question: AgentQuestion::install(window, cx),
            snippet_runs: VecDeque::new(),
            asked_snippet_run: None,
            snippet_values: HashMap::new(),
            offered_settings_version: None,
            status: String::new(),
            is_status_error: false,
            status_clear_task: None,
            window_handle: window.window_handle(),
            file_associations: std::rc::Rc::new(std::cell::RefCell::new(
                FileAssociations::load_or_default(),
            )),
            tabs: vec![],
            active_tab: 0,
            grid,
            is_grid_shown: false,
            is_palette_for_new_tab: false,
            has_grid_tab: false,
            files_view,
            is_files_shown: false,
            tab_scroll: ScrollHandle::new(),
            tab_menu: None,
            had_overlay: false,
            closed_tabs: ClosedTabs::default(),
        }
    }

    fn is_vault_locked(&self, cx: &App) -> bool {
        self.vault_state.read(cx).manager().is_none()
    }

    /// Lock the vault and leave every open session running behind the lock
    /// screen. Sessions keep the route they connected with, so they stay up
    /// and can reconnect without the vault.
    fn lock_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_vault_locked(cx) {
            return;
        }

        self.close_overlays(window, cx);
        self.grid.update(cx, |grid, cx| grid.stop_typing(cx));
        self.delete_hidden_hosts(&hidden_hosts::all(cx), cx);

        // A lock must hold after a restart too.
        crate::touch_id::forget_remembered();
        self.vault_state.update(cx, |vault_state, cx| {
            vault_state.lock();
            cx.notify();
        });
        tracing::info!(open_sessions = self.tabs.len(), "vault locked");
        cx.notify();
    }

    /// Runs before the sleep and again after it: the system may not have left
    /// time for the first.
    fn lock_for_sleep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_lock.note_sleep(cx);
        self.lock_if_due(window, cx);
    }

    fn lock_if_due(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_vault_locked(cx) {
            return;
        }
        let has_unsaved_work =
            self.servers_view.read(cx).has_unsaved_form(cx) || self.has_unsaved_settings(cx);
        if self.auto_lock.is_due(has_unsaved_work, cx) {
            tracing::info!("locking the vault by itself");
            self.lock_vault(window, cx);
        }
    }

    /// Close what sits on top of the main view. Anything left open would keep
    /// vault data alive (an edit form holds cleartext credentials) and would
    /// be back on screen after the next unlock.
    fn close_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_settings(cx);
        self.command_palette = None;
        self.drop_snippet_runs();
        window.close_all_dialogs(cx);
        self.key_share_asked = None;
        self.servers_view.update(cx, |view, cx| view.close_form(cx));
        self.status.clear();
        self.status_clear_task = None;
    }

    /// Called by `RootView` when the vault was deleted. Unlike a lock, this
    /// closes the sessions too: each belongs to a host of the old vault, and
    /// the next vault to open here must not find them.
    pub fn close_everything(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlays(window, cx);
        let closed_sessions = self.tabs.len();
        for session in std::mem::take(&mut self.tabs) {
            let server_id = session.read(cx).server_id.clone();
            self.grid
                .update(cx, |grid, cx| grid.drop_reconnecting(&server_id, cx));
            session.update(cx, |session, cx| session.cleanup_before_close(cx));
        }
        self.pending_snippet_for_server = None;
        self.pending_files_for_server = None;
        self.pending_key_for_server = None;
        self.pending_forward = None;
        self.sessions_owed_startup_snippet.clear();
        self.sessions_owed_reconnect.clear();
        self.reconnected.clear();
        self.picker_owed_after_unlock = None;
        self.tabs_owed_after_unlock = None;
        self.files_view.update(cx, |files, cx| files.reset(cx));
        self.change_active_tab(0, cx);
        tracing::info!(
            closed_sessions,
            "closed everything that belonged to the deleted vault"
        );
    }

    /// Called by `RootView` each time the vault opens: put focus back where
    /// the user works and catch up on what could not be done while locked.
    pub fn resume_after_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.auto_lock.restart();

        if let Some(open_tabs) = self.tabs_owed_after_unlock.take() {
            self.reopen_tabs(open_tabs, window, cx);
        }

        // Reconnects first: each swaps a dead tab for a new one and activates it.
        for session in std::mem::take(&mut self.sessions_owed_reconnect) {
            if let Some(session) = session.upgrade() {
                self.reconnect_session(&session, window, cx);
            }
        }

        // The active tab then takes focus for its terminal, if it has one, and
        // brings back a conflict dialog that the lock closed. A reconnect may
        // have opened a passphrase prompt; focus must stay in it.
        if !window.has_active_dialog(cx) {
            self.refocus_front(window, cx);
        }

        for session in std::mem::take(&mut self.sessions_owed_startup_snippet) {
            if let Some(session) = session.upgrade() {
                self.run_startup_snippet(&session, cx);
            }
        }
        self.try_drain_pending_snippet(cx);
        self.try_drain_pending_key(cx);
        if let Some((extension, local)) = self.picker_owed_after_unlock.take() {
            self.show_picker_for(extension, local, cx);
        }
        self.ask_about_update_checks_soon(window, cx);
    }

    /// Put the "Check for updates?" question if it is still open. It waits a
    /// moment: the dialogs an unlock brings back open on a later tick, and
    /// the question must not end up stacked with them.
    fn ask_about_update_checks_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(UPDATE_QUESTION_DELAY).await;
            this.update_in(cx, |this, window, cx| {
                this.ask_about_update_checks(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Never over the lock screen or another overlay: that one is waiting
    /// for the user, and the question can wait for the next unlock or start.
    fn ask_about_update_checks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_vault_locked(cx) || self.is_overlay_open(window, cx) {
            return;
        }
        let service = UpdateService::global(cx);
        if !service.update(cx, |service, cx| service.take_question(cx)) {
            return;
        }
        let view = cx.new(|_| UpdateConsentView);
        cx.subscribe_in(
            &view,
            window,
            |_, _, event: &UpdateConsentEvent, window, cx| match event {
                // close_dialog puts focus back where it was, often a terminal
                UpdateConsentEvent::Answered => window.close_dialog(cx),
            },
        )
        .detach();
        window.open_dialog(&mut *cx, move |dialog, _, cx| {
            dialog_chrome(dialog)
                .w(scaled_px(DIALOG_NARROW, cx))
                .child(view.clone())
        });
    }

    fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.status = message;
        self.is_status_error = true;
        self.status_clear_task = None;
        cx.notify();
    }

    fn set_status(&mut self, msg: String, cx: &mut Context<Self>) {
        self.status = msg;
        self.is_status_error = false;
        self.status_clear_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(3))
                .await;
            this.update(cx, |app, cx| {
                app.status.clear();
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn on_sidebar_event(
        &mut self,
        event: &SidebarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SidebarEvent::OpenServer(id) => self.open_server_by_id(*id, window, cx),
            SidebarEvent::CloseServer(id) => self.close_server_by_id(*id, window, cx),
            SidebarEvent::DuplicateServerRequested(id) => self.duplicate_server(*id, cx),
            SidebarEvent::ReconnectServer(id) => self.reconnect_server_by_id(*id, window, cx),
            SidebarEvent::ShowAllHosts => {
                self.show_all_servers(cx);
                self.servers_view.update(cx, |view, cx| view.show_all(cx));
            }
            SidebarEvent::ShowGroup(path) => {
                self.show_all_servers(cx);
                self.servers_view.update(cx, |view, cx| {
                    view.pick_scope(HostScope::Group(path.clone()), cx)
                });
            }
            SidebarEvent::ShowFiles => self.show_files(window, cx),
            SidebarEvent::ShowGrid if self.is_grid_shown => {}
            SidebarEvent::ShowGrid => self.toggle_grid(window, cx),
            SidebarEvent::EditServerRequested(id) => self.show_edit_form(*id, window, cx),
            SidebarEvent::DeleteServerRequested(id) => self.delete_hosts(vec![*id], window, cx),
            SidebarEvent::ConnectInNewTab(id) => self.connect_in_new_tab(*id, window, cx),
            SidebarEvent::OpenInSplit(id) => self.open_in_split(*id, window, cx),
            SidebarEvent::ChangeLabels { host, change } => {
                self.change_labels(&[*host], change, window, cx)
            }
            SidebarEvent::SettingsRequested => self.toggle_settings(window, cx),
            SidebarEvent::CloseSettings => self.close_settings_asking(window, cx),
            SidebarEvent::ShowSettingsSection(section) => {
                // The account menu asks for a section while Settings is closed.
                self.open_settings(window, cx);
                if let Some(settings) = self.settings_view.clone() {
                    // A clicked row took the focus; Esc works from the page.
                    // Before the page opens: it may ask a question first.
                    settings.focus_handle(cx).focus(window, cx);
                    settings.update(cx, |settings, cx| {
                        settings.show_section(*section, window, cx)
                    });
                }
            }
            SidebarEvent::TermiusImportRequested => self.show_termius_import(window, cx),
            SidebarEvent::FeedbackRequested => self.show_feedback_dialog(window, cx),
            SidebarEvent::LockRequested => self.lock_vault(window, cx),
            SidebarEvent::ExportKeyRequested { host, key } => {
                self.add_key_to_host(*host, *key, window, cx)
            }
            SidebarEvent::ShowTab(session_id) => {
                if let Some(idx) = self.tab_index_for_host(session_id, cx) {
                    self.change_active_tab(idx, cx);
                }
            }
            SidebarEvent::CloseTab(session_id) => {
                if let Some(idx) = self.tab_index_for_host(session_id, cx) {
                    self.close_tab_asking(idx, window, cx);
                }
            }
        }
    }

    /// One of the pages the main sidebar leads to, not the settings themselves.
    fn is_vault_page_open(&self, cx: &App) -> bool {
        self.settings_view
            .as_ref()
            .is_some_and(|settings| settings.read(cx).active_section().is_in_main_sidebar(cx))
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_vault_page_open(cx) {
            self.open_settings_section(SettingsSection::Appearance, window, cx);
        } else if self.settings_view.is_some() {
            self.close_settings_asking(window, cx);
        } else {
            self.open_settings(window, cx);
        }
    }

    /// Settings take the window's main area and the sidebar; the tab or host
    /// list that was in front stays as it was underneath.
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_view.is_some() {
            return;
        }
        self.command_palette = None;
        self.grid.update(cx, |grid, cx| grid.stop_typing(cx));
        let sv = cx.new(|cx| SettingsView::new(self.vault_state.clone(), window, cx));
        cx.subscribe_in(
            &sv,
            window,
            |this, _, event: &SettingsViewEvent, window, cx| match event {
                SettingsViewEvent::Close => this.close_settings_asking(window, cx),
                SettingsViewEvent::SectionShown(section) => {
                    let section = Some(*section);
                    this.sidebar
                        .update(cx, |sidebar, cx| sidebar.set_settings_section(section, cx));
                }
                SettingsViewEvent::LockRequested => this.lock_vault(window, cx),
                SettingsViewEvent::RestoreRequested => {
                    this.show_import_dialog(window, cx);
                }
                SettingsViewEvent::ViewUpdate => {
                    this.close_settings(window, cx);
                    this.show_update_dialog(window, cx);
                }
                SettingsViewEvent::ShowWhatsNew => this.show_whats_new_dialog(window, cx),
                SettingsViewEvent::NewForward => {
                    this.close_settings(window, cx);
                    this.show_host_picker_for_forward(window, cx);
                }
                SettingsViewEvent::EditHost(id) => {
                    this.close_settings(window, cx);
                    this.show_edit_form(*id, window, cx);
                }
                SettingsViewEvent::ToggleForward { host, forward } => {
                    this.toggle_forward_of(*host, forward, window, cx)
                }
                SettingsViewEvent::AddKeyToHost(key_id) => {
                    this.close_settings(window, cx);
                    this.show_host_picker_for_key(*key_id, window, cx);
                }
                SettingsViewEvent::KeyCertificateChanged(key_id) => {
                    this.push_certificate_to_sessions(*key_id, cx);
                }
                SettingsViewEvent::RunSnippet(snippet_id) => {
                    let id = *snippet_id;
                    this.close_settings(window, cx);
                    this.run_snippet_in_front(id, window, cx);
                }
            },
        )
        .detach();
        sv.update(cx, |settings, cx| settings.set_sessions(&self.tabs, cx));
        let section = sv.read(cx).active_section();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.clear_settings_search(window, cx);
            sidebar.set_settings_section(Some(section), cx)
        });
        self.settings_view = Some(sv);
        cx.notify();
    }

    fn open_settings_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_vault_locked(cx) {
            return;
        }
        self.open_settings(window, cx);
        if let Some(view) = self.settings_view.clone() {
            view.update(cx, |view, cx| view.show_section(section, window, cx));
        }
    }

    /// Back to where the user was: the host list or the tab in front.
    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.drop_settings(cx) {
            return;
        }
        self.focus_front_tab(window, cx);
        cx.notify();
    }

    fn close_settings_asking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_changes = self.has_unsaved_settings(cx);
        confirm_dialog::ask_to_discard(
            self,
            has_changes,
            tr(UNSAVED_SETTINGS),
            window,
            cx,
            Self::close_settings,
        );
    }

    /// Drop Settings for something the user asked to see instead, after a
    /// question when a snippet or proxy in them is not saved.
    fn leave_settings_for(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.command_palette = None;
        let has_changes = self.has_unsaved_settings(cx);
        if has_changes {
            // The palette may have had the keys and is gone; "Cancel" gives them back.
            self.focus_main(window, cx);
        }
        confirm_dialog::ask_to_discard(
            self,
            has_changes,
            tr(UNSAVED_SETTINGS),
            window,
            cx,
            move |this, window, cx| {
                this.drop_settings(cx);
                action(this, window, cx);
                cx.notify();
            },
        );
    }

    fn has_unsaved_settings(&self, cx: &App) -> bool {
        self.settings_view
            .as_ref()
            .is_some_and(|settings| settings.read(cx).has_unsaved_changes(cx))
    }

    /// The keys back to Settings while they are open, else to this view.
    fn focus_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.settings_view {
            Some(settings) => settings.focus_handle(cx).focus(window, cx),
            None if self.is_grid_shown || self.is_files_shown => self.focus_front_tab(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
    }

    /// Settings gone without moving the focus. False if they were not open.
    fn drop_settings(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings_view.take().is_none() {
            return false;
        }
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_settings_section(None, cx));
        true
    }

    fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.is_some() {
            self.command_palette = None;
            self.focus_main(window, cx);
        } else {
            self.is_palette_for_new_tab = false;
            let has_active_server = self.active_session_shell_handle(cx).is_some();
            let active_server_id: Option<Uuid> = self
                .tabs
                .get(self.active_tab)
                .and_then(|s| Uuid::parse_str(&s.read(cx).server_id).ok());
            let front = PaletteFront {
                has_session: active_server_id.is_some(),
                is_split: self
                    .tabs
                    .get(self.active_tab)
                    .is_some_and(|s| s.read(cx).split.is_some()),
                is_grid: self.is_grid_shown,
                has_several_terminals: self.grid.read(cx).terminal_count() > 1,
                ..PaletteFront::default()
            };
            let connected_ids = self.open_host_ids(cx);
            let vault_state = self.vault_state.clone();
            let tools = self
                .session_on_screen()
                .filter(|session| session.read(cx).is_connected())
                .map(|session| session.read(cx).server_tools(cx));
            let palette = cx.new(|cx| {
                let mut palette = CommandPalette::new(
                    vault_state,
                    has_active_server,
                    front,
                    active_server_id,
                    connected_ids,
                    window,
                    cx,
                );
                if let Some(tools) = tools {
                    palette.follow_tools(&tools, cx);
                }
                palette
            });
            cx.subscribe_in(
                &palette,
                window,
                |this, _, event: &CommandPaletteEvent, window, cx| {
                    match event {
                        CommandPaletteEvent::Close => {
                            this.command_palette = None;
                            this.focus_main(window, cx);
                            cx.notify();
                        }
                        CommandPaletteEvent::OpenServer(id) => {
                            let id = *id;
                            this.command_palette = None;
                            let is_new_tab = this.is_palette_for_new_tab;
                            this.leave_settings_for(window, cx, move |this, window, cx| {
                                match is_new_tab {
                                    true => this.connect_in_new_tab(id, window, cx),
                                    false => this.open_server_by_id(id, window, cx),
                                }
                            });
                            cx.notify();
                        }
                        CommandPaletteEvent::QuickConnect(target) => {
                            let target = target.clone();
                            this.command_palette = None;
                            this.leave_settings_for(window, cx, move |this, window, cx| {
                                this.quick_connect(&target, window, cx)
                            });
                            cx.notify();
                        }
                        CommandPaletteEvent::RunSnippet {
                            snippet_id,
                            server_id,
                        } => {
                            let (snip, server_id) = (*snippet_id, *server_id);
                            this.command_palette = None;
                            this.leave_settings_for(window, cx, move |this, window, cx| {
                                match server_id {
                                    None => {
                                        this.focus_main(window, cx);
                                        this.run_snippet_in_front(snip, window, cx);
                                    }
                                    Some(srv) => this.run_snippet_on_host(snip, srv, window, cx),
                                }
                            });
                            cx.notify();
                        }
                        CommandPaletteEvent::RunCommand(command) => {
                            let command = *command;
                            this.command_palette = None;
                            // Commands that act on a session show it.
                            if matches!(
                                command,
                                PaletteCommand::OpenSettings
                                    | PaletteCommand::SetTheme(_)
                                    | PaletteCommand::LockVault
                            ) {
                                this.focus_main(window, cx);
                                this.run_palette_command(command, window, cx);
                            } else {
                                this.leave_settings_for(window, cx, move |this, window, cx| {
                                    this.focus_main(window, cx);
                                    this.run_palette_command(command, window, cx);
                                });
                            }
                            cx.notify();
                        }
                        // Only the left-source and key pickers emit these.
                        CommandPaletteEvent::LeftSourcePicked(_)
                        | CommandPaletteEvent::HostPickedForKey(_)
                        | CommandPaletteEvent::HostPickedForForward(_) => {}
                    }
                },
            )
            .detach();
            self.command_palette = Some(palette);
        }
        cx.notify();
    }

    fn run_palette_command(
        &mut self,
        command: PaletteCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            PaletteCommand::NewHost => self.show_server_form(FormMode::Add, window, cx),
            PaletteCommand::ImportHosts => {
                self.show_import_dialog(window, cx);
            }
            PaletteCommand::OpenSettings => self.open_settings(window, cx),
            PaletteCommand::LockVault => self.lock_vault(window, cx),
            PaletteCommand::SetTheme(pref) => {
                crate::ui::settings::set_theme_preference(pref, window, cx)
            }
            PaletteCommand::CloseSession => {
                self.close_tab_asking(self.active_tab, window, cx);
                // The palette had the focus; give it to the tab that is now shown.
                if !window.has_active_dialog(cx) {
                    self.refocus_front(window, cx);
                }
            }
            PaletteCommand::ToggleGrid => self.toggle_grid(window, cx),
            PaletteCommand::ShowFiles => self.show_files(window, cx),
            PaletteCommand::ReopenClosedTab => self.reopen_closed_tab(window, cx),
            PaletteCommand::NewTerminal => self.open_extra_terminal(cx),
            PaletteCommand::SplitTerminal => self.split_terminal(cx),
            PaletteCommand::JoinTerminals => self.join_terminals(cx),
            PaletteCommand::SwapPanes => {
                if let Some(session) = self.tabs.get(self.active_tab) {
                    session.update(cx, |session, cx| session.swap_panes(cx));
                }
            }
            PaletteCommand::LocalTerminalBeside => self.open_local_beside(window, cx),
            PaletteCommand::OpenLocalTerminal => self.open_local_terminal(window, cx),
            PaletteCommand::ToggleSftpPane => self.toggle_sftp_pane(cx),
            PaletteCommand::ToggleSidebar => self.toggle_sidebar(cx),
            PaletteCommand::ToggleServerPanel => self.toggle_server_panel(cx),
            PaletteCommand::ShowTool(tool) => {
                if let Some(session) = self.session_on_screen() {
                    session.update(cx, |session, cx| session.show_server_tool(tool, cx));
                }
            }
            PaletteCommand::SetUpCommandMarks => {
                if let Some(session) = self.tabs.get(self.active_tab) {
                    session.update(cx, |session, cx| session.ask_to_set_up_marks(window, cx));
                }
            }
            PaletteCommand::FocusFiles => {
                let Some(session) = self.tabs.get(self.active_tab) else {
                    return;
                };
                session.update(cx, |session, cx| session.toggle_files_focus(window, cx));
            }
            PaletteCommand::GoToTerminalFolder => self.go_to_terminal_folder(cx),
            PaletteCommand::ReconnectSession => {
                let Some(session) = self.tabs.get(self.active_tab) else {
                    return;
                };
                let session = session.clone();
                self.reconnect_session_asking(&session, window, cx);
            }
            PaletteCommand::ChooseLeftSource => {
                let Some(session) = self.tabs.get(self.active_tab) else {
                    return;
                };
                let session = session.clone();
                self.show_left_source_picker(&session, window, cx);
            }
        }
    }

    /// Ask what the left file pane of `session` should show: this computer
    /// or another saved server.
    fn show_left_source_picker(
        &mut self,
        session: &Entity<ServerSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The list of hosts and their credentials are in the vault.
        if self.is_vault_locked(cx) {
            return;
        }
        if let Some(refusal) = session.read(cx).left_switch_refusal(cx) {
            self.set_error(refusal, cx);
            return;
        }
        let Ok(session_server_id) = Uuid::parse_str(&session.read(cx).server_id) else {
            return;
        };
        let connected_ids = self.open_host_ids(cx);

        self.drop_settings(cx);
        let vault_state = self.vault_state.clone();
        let palette = cx.new(|cx| {
            CommandPalette::new_left_source_picker(
                vault_state,
                Some(session_server_id),
                connected_ids,
                window,
                cx,
            )
        });
        let session = session.downgrade();
        cx.subscribe_in(
            &palette,
            window,
            move |this, _, event: &CommandPaletteEvent, window, cx| {
                let choice = match event {
                    CommandPaletteEvent::Close => None,
                    CommandPaletteEvent::LeftSourcePicked(choice) => Some(*choice),
                    // The picker lists nothing that emits the other events.
                    _ => return,
                };
                this.command_palette = None;
                this.focus_handle.focus(window, cx);
                if let Some(choice) = choice {
                    this.open_peer(&session, choice, window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.command_palette = Some(palette);
        cx.notify();
    }

    /// Put `choice` in the left file pane of `session`: this computer
    /// (`None`) or a saved server. The server gets a connection of its own,
    /// so it does not matter whether it also has a tab.
    fn open_peer(
        &mut self,
        session: &WeakEntity<ServerSession>,
        choice: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_entity) = session.upgrade() else {
            return;
        };
        // The picker had the keys. They go to the pane the choice is about
        // and follow it from there: placeholder first, then the file list.
        session_entity.update(cx, |session, cx| session.focus_left_files(window, cx));
        let entry_id = choice.map(|id| id.to_string());
        if session_entity.read(cx).is_left_source(entry_id.as_deref()) {
            return;
        }
        // The pane may know the chosen host by the id it had before its team
        // vault was lost. It is the same host, and it is already shown.
        let shown = session_entity
            .read(cx)
            .left_source_entry()
            .and_then(|id| Uuid::parse_str(id).ok());
        let is_shown_under_old_id = match (shown, choice, self.vault_state.read(cx).manager()) {
            (Some(shown), Some(choice), Some(vault)) => vault.current_id(shown) == choice,
            _ => false,
        };
        if is_shown_under_old_id {
            return;
        }
        let Some(id) = choice else {
            session_entity.update(cx, |session, cx| session.use_local_left(cx));
            return;
        };
        let entry = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_entry(id).ok());
        let Some(entry) = entry else { return };
        self.connect_with_prompt(
            entry,
            ConnectIntent::AttachLeft(session.clone()),
            window,
            cx,
        );
    }

    fn try_drain_pending_snippet(&mut self, cx: &mut Context<Self>) {
        let Some((server_id, snippet_id)) = self.pending_snippet_for_server.clone() else {
            return;
        };
        // The snippet is read from the vault; `resume_after_unlock` tries again.
        if self.is_vault_locked(cx) {
            return;
        }
        // The host's own tab, not the one in front: the user may have
        // switched tabs while it was connecting.
        let Some(idx) = self.tab_index_for_host(&server_id, cx) else {
            return;
        };
        let session = self.tabs[idx].clone();
        if session.read(cx).shell_handle(cx).is_none() {
            return;
        }
        self.pending_snippet_for_server = None;
        self.run_snippet_on_session(snippet_id, &session, cx);
    }

    /// The connect a snippet or key was queued for did not start, so it must
    /// not run on some later connect to the same host.
    fn forget_pending_snippet(&mut self, server_id: Uuid, cx: &mut Context<Self>) {
        self.reconnected.remove(&server_id);
        self.pending_forward
            .take_if(|(pending, _)| *pending == server_id);
        self.pending_files_for_server
            .take_if(|pending| *pending == server_id);
        let server_id = server_id.to_string();
        self.grid
            .update(cx, |grid, cx| grid.drop_reconnecting(&server_id, cx));
        let is_key_for_host = self
            .pending_key_for_server
            .as_ref()
            .is_some_and(|(pending, _)| *pending == server_id);
        if is_key_for_host {
            self.pending_key_for_server = None;
        }
        let is_for_host = self
            .pending_snippet_for_server
            .as_ref()
            .is_some_and(|(pending, _)| *pending == server_id);
        if is_for_host {
            self.pending_snippet_for_server = None;
        }
    }

    fn open_host_ids(&self, cx: &App) -> std::collections::HashSet<String> {
        let ids = self.tabs.iter().map(|s| s.read(cx).server_id.clone());
        ids.collect()
    }

    /// Ask which host gets the key, then sign in there and add it.
    fn show_host_picker_for_key(
        &mut self,
        key_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key_name = match self
            .vault_state
            .read(cx)
            .manager()
            .map(|vm| vm.get_key(key_id))
        {
            Some(Ok(key)) => key.name.clone(),
            _ => return,
        };
        let connected_ids = self.open_host_ids(cx);
        let vault_state = self.vault_state.clone();
        let palette = cx.new(|cx| {
            CommandPalette::new_host_picker_for_key(
                vault_state,
                key_name,
                connected_ids,
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &palette,
            window,
            move |this, _, event: &CommandPaletteEvent, window, cx| {
                let host = match event {
                    CommandPaletteEvent::Close => None,
                    CommandPaletteEvent::HostPickedForKey(host) => Some(*host),
                    // The picker lists nothing that emits the other events.
                    _ => return,
                };
                this.command_palette = None;
                this.focus_handle.focus(window, cx);
                if let Some(host) = host {
                    this.add_key_to_host(host, key_id, window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.command_palette = Some(palette);
        cx.notify();
    }

    fn show_host_picker_for_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connected_ids = self.open_host_ids(cx);
        let vault_state = self.vault_state.clone();
        let palette = cx.new(|cx| {
            CommandPalette::new_host_picker_for_forward(vault_state, connected_ids, window, cx)
        });
        cx.subscribe_in(
            &palette,
            window,
            |this, _, event: &CommandPaletteEvent, window, cx| {
                let host = match event {
                    CommandPaletteEvent::Close => None,
                    CommandPaletteEvent::HostPickedForForward(host) => Some(*host),
                    // The picker lists nothing that emits the other events.
                    _ => return,
                };
                this.command_palette = None;
                this.focus_handle.focus(window, cx);
                if let Some(host) = host {
                    this.leave_form_for(window, cx, move |this, window, cx| {
                        this.open_edit_form(host, window, cx);
                        let form = this.servers_view.read(cx).form();
                        if let Some(form) = form {
                            form.update(cx, |form, cx| form.enter_add_forward(window, cx));
                        }
                    });
                }
                cx.notify();
            },
        )
        .detach();
        self.command_palette = Some(palette);
        cx.notify();
    }

    /// Of a host that is not connected: opens it, and the forward starts with the connection.
    fn toggle_forward_of(
        &mut self,
        host: Uuid,
        forward: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.sessions_of(host, cx).into_iter().next();
        if let Some(session) = &session {
            if session.read(cx).connection.is_some() {
                session.update(cx, |session, cx| {
                    session.toggle_forward(forward.to_string(), cx)
                });
                return;
            }
        }
        let forward = forward.to_string();
        self.leave_settings_for(window, cx, move |this, window, cx| {
            let Some(session) = this.sessions_of(host, cx).into_iter().next() else {
                this.pending_forward = Some((host, forward.clone()));
                this.open_server_by_id(host, window, cx);
                return;
            };
            // Open but not connected: it takes the forward along when it is.
            session.update(cx, |session, _| session.want_forward(&forward));
            if tab_bar::session_status(session.read(cx)) == HostStatus::Disconnected {
                this.reconnect_session(&session, window, cx);
            } else {
                this.open_server_by_id(host, window, cx);
            }
        });
    }

    /// Connects with the host's own sign-in (an open tab is reused) and adds the key once connected.
    fn add_key_to_host(
        &mut self,
        host: Uuid,
        key_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_key_for_server = Some((host.to_string(), key_id));
        self.open_server_by_id(host, window, cx);
        self.try_drain_pending_key(cx);
    }

    fn try_drain_pending_key(&mut self, cx: &mut Context<Self>) {
        let Some((server_id, key_id)) = self.pending_key_for_server.clone() else {
            return;
        };
        if self.is_vault_locked(cx) {
            return;
        }
        let Some(idx) = self.tab_index_for_host(&server_id, cx) else {
            return;
        };
        let session = self.tabs[idx].read(cx);
        if session.shell_handle(cx).is_none() {
            return;
        }
        let Some(conn) = session.connection.clone() else {
            return;
        };
        let host_name = session.conn_info.display_name().to_string();
        self.pending_key_for_server = None;

        let key = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_key(key_id).ok())
            .map(|key| (key.name.clone(), key.public_line()));
        let Some(script) = key.as_ref().and_then(|(name, public_key)| {
            crate::authorized_keys::install_script(public_key, &format!("{name}@flint"))
        }) else {
            self.set_error(
                tr("The key was not added: its public key could not be read.").into(),
                cx,
            );
            return;
        };
        let key_name = key.map(|(name, _)| name).unwrap_or_default();
        tracing::info!(host = %host_name, %key_id, "adding a key to authorized_keys");
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let command = crate::server_stats::command_for(&script);
            let output = crate::ui::server_session::run_command(
                &conn,
                command,
                std::time::Duration::from_secs(30),
                &executor,
            )
            .await;
            let outcome = crate::authorized_keys::outcome(output.as_deref());
            this.update(cx, |this, cx| match outcome {
                Ok(crate::authorized_keys::Outcome::Added) => this.set_status(
                    trf!(
                        "Added \u{201C}{key_name}\u{201D} to {host_name}.",
                        key_name = key_name,
                        host_name = host_name
                    ),
                    cx,
                ),
                Ok(crate::authorized_keys::Outcome::AlreadyThere) => this.set_status(
                    trf!(
                        "{host_name} already has \u{201C}{key_name}\u{201D}.",
                        host_name = host_name,
                        key_name = key_name
                    ),
                    cx,
                ),
                Err(problem) => {
                    tracing::warn!(host = %host_name, %problem, "could not add the key");
                    this.set_error(
                        trf!(
                            "Could not add \u{201C}{key_name}\u{201D} to {host_name}: {problem}",
                            key_name = key_name,
                            host_name = host_name,
                            problem = tr_error(&problem)
                        ),
                        cx,
                    );
                }
            })
            .ok();
        })
        .detach();
    }

    fn tab_index_for_host(&self, server_id: &str, cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|session| session.read(cx).server_id == server_id)
    }

    /// For the calls of coding agents: where the host's tab is connected to, and how.
    pub(crate) fn open_connection(
        &self,
        server_id: &str,
        cx: &App,
    ) -> Option<(Connection, crate::ssh::SshConnection)> {
        let session = self.tabs.get(self.tab_index_for_host(server_id, cx)?)?;
        let session = session.read(cx);
        // Without a shell the sign-in is still going on.
        session
            .shell_handle(cx)
            .filter(|_| session.is_connected())?;
        Some((session.conn_info.clone(), session.connection.clone()?))
    }

    fn active_session_shell_handle(&self, cx: &App) -> Option<crate::shell::ShellHandle> {
        let session = self.tabs.get(self.active_tab)?;
        session.read(cx).shell_handle(cx)
    }

    /// On the host in front, or on one the user chooses when there is none.
    fn run_snippet_in_front(
        &mut self,
        snippet_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let front = self.tabs.get(self.active_tab);
        match front.filter(|session| !session.read(cx).is_local).cloned() {
            Some(session) => self.run_snippet_on_session(snippet_id, &session, cx),
            None => self.show_host_picker_for_snippet(snippet_id, window, cx),
        }
    }

    /// Opens the host first if needed.
    fn run_snippet_on_host(
        &mut self,
        snippet_id: Uuid,
        host: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_snippet_for_server = Some((host.to_string(), snippet_id));
        self.open_server_by_id(host, window, cx);
        // Runs the snippet if the host was already connected. Otherwise the
        // Connected handler does.
        self.try_drain_pending_snippet(cx);
    }

    fn show_host_picker_for_snippet(
        &mut self,
        snippet_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snippet = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_snippet(snippet_id).ok());
        let Some(name) = snippet.map(|snippet| snippet.name.clone()) else {
            return;
        };
        let connected_ids = self.open_host_ids(cx);
        let vault_state = self.vault_state.clone();
        let palette = cx.new(|cx| {
            CommandPalette::new_host_picker_for_snippet(
                vault_state,
                snippet_id,
                name,
                connected_ids,
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &palette,
            window,
            |this, _, event: &CommandPaletteEvent, window, cx| {
                let picked = match event {
                    CommandPaletteEvent::Close => None,
                    CommandPaletteEvent::RunSnippet {
                        snippet_id,
                        server_id,
                    } => server_id.map(|host| (*snippet_id, host)),
                    // The picker lists nothing that emits the other events.
                    _ => return,
                };
                this.command_palette = None;
                this.focus_front_tab(window, cx);
                if let Some((snippet_id, host)) = picked {
                    this.run_snippet_on_host(snippet_id, host, window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.command_palette = Some(palette);
        cx.notify();
    }

    fn run_snippet_on_session(
        &mut self,
        snippet_id: Uuid,
        session: &Entity<ServerSession>,
        cx: &mut Context<Self>,
    ) {
        let Ok(server_id) = Uuid::parse_str(&session.read(cx).server_id) else {
            return;
        };
        let script = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.script_for_host(server_id, snippet_id));
        let Some(script) = script else {
            tracing::warn!(?snippet_id, "snippet not found for run");
            return;
        };
        let run = SnippetRun {
            session: session.downgrade(),
            server_id,
            snippet_id,
            template: Template::new(&script),
            is_startup: false,
            script: None,
            unclear_terminal: None,
            allowed_terminal: None,
        };
        self.run_or_ask(run, script, cx);
    }

    /// Send a snippet to its session, or first ask for its variables: the
    /// shell on the host would read an unknown one as nothing. Every way to
    /// run a snippet ends here.
    fn run_or_ask(&mut self, mut run: SnippetRun, script: String, cx: &mut Context<Self>) {
        run.script = (!run.template.needs_answer()).then_some(script);
        self.go_on_with_snippet(run, cx);
    }

    fn go_on_with_snippet(&mut self, run: SnippetRun, cx: &mut Context<Self>) {
        // Not connected: it says so at once instead of asking first.
        if run.shell(cx).is_none() || (run.is_startup && run.script.is_some()) {
            self.type_snippet(run, cx);
        } else if run.is_startup {
            self.queue_snippet_question(run, cx);
        } else {
            self.check_snippet_terminal(run, cx);
        }
    }

    fn queue_snippet_question(&mut self, run: SnippetRun, cx: &mut Context<Self>) {
        // A session that connected again asks about its startup snippet once.
        let is_waiting = self
            .asked_snippet_run
            .iter()
            .chain(&self.snippet_runs)
            .any(|other| other.is_startup && other.session == run.session);
        if run.is_startup && is_waiting {
            return;
        }
        self.snippet_runs.push_back(run);
        cx.notify();
    }

    /// Look at what has the keys before a snippet the user runs is typed or asked about.
    fn check_snippet_terminal(&mut self, mut run: SnippetRun, cx: &mut Context<Self>) {
        let Some(session) = run.session.upgrade() else {
            return;
        };
        let obstacle = session.read(cx).snippet_obstacle(cx);
        let checked = run.terminal(cx);
        cx.spawn(async move |this, cx| {
            let obstacle = obstacle.await;
            this.update(cx, |this, cx| {
                // tmux takes a moment to answer, and the user may have switched terminals.
                if run.terminal(cx) != checked {
                    this.go_on_with_snippet(run, cx);
                    return;
                }
                match obstacle {
                    Some(SnippetObstacle::PasswordPrompt) => this.set_error(
                        tr("The snippet did not run: the terminal asks for a password. Answer it or open another terminal.")
                            .to_string(),
                        cx,
                    ),
                    Some(SnippetObstacle::FullScreenProgram) if run.allowed_terminal != checked => {
                        run.unclear_terminal = checked;
                        this.queue_snippet_question(run, cx);
                    }
                    _ if run.script.is_some() => this.type_snippet(run, cx),
                    _ => this.queue_snippet_question(run, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn type_snippet(&mut self, run: SnippetRun, cx: &mut Context<Self>) {
        let Some(shell) = run.shell(cx) else {
            tracing::warn!(snippet_id = %run.snippet_id, "no shell to run the snippet in");
            self.set_error(
                tr("The snippet did not run: not connected.").to_string(),
                cx,
            );
            return;
        };
        // Nobody pressed Run for a startup snippet, so it moves and says nothing.
        if !run.is_startup && !self.show_snippet_terminal(&run, cx) {
            self.set_error(
                tr("The snippet did not run: its terminal is not in the grid, and the grid is full. Remove a terminal first.")
                    .to_string(),
                cx,
            );
            return;
        }
        let Some(script) = run.script else {
            return;
        };
        self.record_snippet_used(run.snippet_id, run.server_id, cx);
        send_script(shell, script, cx);
    }

    /// A terminal on this computer may be in front of the one the snippet goes to. `false` when
    /// that one cannot be brought on screen.
    fn show_snippet_terminal(&mut self, run: &SnippetRun, cx: &mut Context<Self>) -> bool {
        let front = self.tabs.get(self.active_tab).cloned();
        let Some(session) = front.filter(|front| front.downgrade() == run.session) else {
            return true;
        };
        let target = session.read(cx).server_terminal(cx).map(|terminal| {
            let terminal = terminal.read(cx);
            (terminal.tile_id, terminal.unseen.is_shown)
        });
        let Some((tile, is_shown)) = target else {
            return true;
        };
        if !self.is_grid_shown {
            if !is_shown {
                session.update(cx, |session, cx| session.show_tile(tile, cx));
            }
            return true;
        }
        if !is_shown && !self.grid.update(cx, |grid, cx| grid.show_tile(tile, cx)) {
            return false;
        }
        if let Some(name) = self.grid.read(cx).name_while_typing(tile, cx) {
            self.set_status(
                trf!("The snippet ran only in {terminal}", terminal = name),
                cx,
            );
        }
        true
    }

    /// The next snippet to ask about: one of the tab in front, and only while
    /// nothing else is open.
    fn next_snippet_run(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        if self.snippet_runs.is_empty()
            || self.is_vault_locked(cx)
            || self.is_overlay_open(window, cx)
        {
            return None;
        }
        let front = self.tabs.get(self.active_tab)?.downgrade();
        self.snippet_runs
            .iter()
            .position(|run| run.session == front)
    }

    fn ask_next_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.next_snippet_run(window, cx);
        let Some(run) = index.and_then(|index| self.snippet_runs.remove(index)) else {
            return;
        };
        if run.unclear_terminal.is_some() {
            self.ask_to_type_into_program(run, window, cx);
            return;
        }
        let Some(session) = run.session.upgrade() else {
            return;
        };
        let initial = run.template.variables.iter().map(|variable| {
            let key = (run.snippet_id, variable.name.clone());
            let last = self.snippet_values.get(&key).cloned();
            last.or(variable.default.clone()).unwrap_or_default()
        });
        let question = SnippetQuestion {
            template: run.template.clone(),
            host: session.read(cx).conn_info.display_name().to_string(),
            initial: initial.collect(),
            is_asked_for: !run.is_startup,
        };
        self.asked_snippet_run = Some(run);
        let view = cx.weak_entity();
        snippet_prompt::ask(question, window, cx, move |answer, _, cx| {
            view.update(cx, |this, cx| this.finish_snippet_run(answer, cx))
                .ok();
        });
    }

    fn ask_to_type_into_program(
        &mut self,
        run: SnippetRun,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let question = Question {
            title: tr("Type the snippet into the open program?").into(),
            message: tr("A full-screen program is open in the terminal. If it is an editor, the text of the snippet goes into it. In tmux or screen it runs as usual.").into(),
            preview: None,
            confirm_label: tr("Type anyway").into(),
            is_danger: true,
        };
        // After "Cancel" it stays here until the next question takes its place.
        self.asked_snippet_run = Some(run);
        let view = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            view.update(cx, |this, cx| {
                if let Some(mut run) = this.asked_snippet_run.take() {
                    run.allowed_terminal = run.unclear_terminal.take();
                    this.go_on_with_snippet(run, cx);
                }
            })
            .ok();
        });
    }

    fn finish_snippet_run(&mut self, answer: SnippetAnswer, cx: &mut Context<Self>) {
        let Some(mut run) = self.asked_snippet_run.take() else {
            return;
        };
        let SnippetAnswer::Run { script, values } = answer else {
            return;
        };
        for (name, value) in values {
            self.snippet_values.insert((run.snippet_id, name), value);
        }
        run.script = Some(script);
        self.go_on_with_snippet(run, cx);
    }

    /// Drop the open question, the waiting ones and the values of earlier
    /// ones. A startup snippet is asked about again after the next unlock.
    fn drop_snippet_runs(&mut self) {
        self.snippet_values.clear();
        let runs = self.asked_snippet_run.take().into_iter();
        for run in runs.chain(self.snippet_runs.drain(..)) {
            if run.is_startup && !self.sessions_owed_startup_snippet.contains(&run.session) {
                self.sessions_owed_startup_snippet.push(run.session);
            }
        }
    }

    /// Run the host's startup snippet on the session that just connected.
    /// Every reconnect gets a fresh shell, so it runs again. A tmux session
    /// from before has had it already.
    fn run_startup_snippet(&mut self, session: &Entity<ServerSession>, cx: &mut Context<Self>) {
        let terminal = session.read(cx).server_terminal(cx);
        let tmux = terminal.and_then(|terminal| terminal.read(cx).tmux);
        if tmux.is_some_and(|tmux| tmux.start == TmuxStart::Attached) {
            return;
        }
        let Ok(server_id) = Uuid::parse_str(&session.read(cx).server_id) else {
            return;
        };
        if self.is_vault_locked(cx) {
            let session = session.downgrade();
            if !self.sessions_owed_startup_snippet.contains(&session) {
                self.sessions_owed_startup_snippet.push(session);
            }
            return;
        }
        let startup = self.vault_state.read(cx).manager().and_then(|vm| {
            let snippet_id = vm.get_entry(server_id).ok()?.startup_snippet?;
            Some((snippet_id, vm.script_for_host(server_id, snippet_id)?))
        });
        let Some((snippet_id, script)) = startup else {
            return;
        };
        if session.read(cx).shell_handle(cx).is_none() {
            return;
        }

        tracing::info!(%server_id, %snippet_id, "running startup snippet");
        let run = SnippetRun {
            session: session.downgrade(),
            server_id,
            snippet_id,
            template: Template::new(&script),
            is_startup: true,
            script: None,
            unclear_terminal: None,
            allowed_terminal: None,
        };
        self.run_or_ask(run, script, cx);
    }

    /// Give the keys to the terminal of the tab in front. `false` when there
    /// is no such terminal.
    fn focus_active_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.tabs.get(self.active_tab) else {
            return false;
        };
        let terminal = session
            .read(cx)
            .active_terminal()
            .map(|terminal| terminal.read(cx).focus_handle(cx));
        let Some(terminal) = terminal else {
            return false;
        };
        terminal.focus(window, cx);
        true
    }

    fn set_active_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        self.change_active_tab(idx, cx);

        if let Some(session) = self.tabs.get(idx) {
            let session = session.clone();
            self.focus_front_tab(window, cx);
            self.open_conflict_dialog(session.clone(), cx);
            // A question asked while another tab was in front.
            self.open_transfer_conflict_dialog(session, cx);
        } else {
            self.focus_handle.focus(window, cx);
        }
    }

    /// Give the keys back to what is on screen, the grid or a tab.
    fn refocus_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_files_shown {
            self.focus_front_tab(window, cx);
            self.open_files_conflict_dialog(cx);
        } else if self.is_grid_shown {
            self.focus_front_tab(window, cx);
        } else {
            self.set_active_tab(self.active_tab, window, cx);
        }
    }

    /// Give the keys to the tab in front: its terminal, the field it waits
    /// on, or this view while it has neither. They must not stay on the tab
    /// that was in front before: its elements are no longer drawn, and gpui
    /// then hands every key to the window root, past the shortcuts here
    /// (Cmd+1 did nothing while the tab in front was still connecting).
    fn focus_front_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_grid_shown {
            self.focused_tab = Some(self.grid.entity_id());
            self.grid.focus_handle(cx).focus(window, cx);
            return;
        }
        if self.is_files_shown {
            self.focused_tab = Some(self.files_view.entity_id());
            self.files_view.focus_handle(cx).focus(window, cx);
            return;
        }
        let front = self.tabs.get(self.active_tab).cloned();
        self.focused_tab = front.as_ref().map(|session| session.entity_id());
        let is_host_list = front.is_none();
        match front.and_then(|session| session.read(cx).focus_target(cx)) {
            Some(target) => target.focus(window, cx),
            // The host list takes the arrow keys.
            None if is_host_list => self.servers_view.focus_handle(cx).focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
    }

    /// `focus_front_tab` for every way a tab can come to the front: a click
    /// in the sidebar, a closed tab, a host opened from the list. A dialog
    /// or an overlay keeps the keys until it closes.
    fn focus_front_tab_if_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let front = match self.is_grid_shown {
            true => Some(self.grid.entity_id()),
            false if self.is_files_shown => Some(self.files_view.entity_id()),
            false => self
                .tabs
                .get(self.active_tab)
                .map(|session| session.entity_id()),
        };
        if front == self.focused_tab || self.is_overlay_open(window, cx) {
            return;
        }
        self.focus_front_tab(window, cx);
        // A question asked while another tab was in front.
        if let Some(session) = self.session_on_screen().cloned() {
            self.open_conflict_dialog(session, cx);
        }
    }

    /// Show the shortcut hints once the modifier has been held a moment, and
    /// hide them as soon as it is let go or joined by another one.
    fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Over the palette the hints would only shine through the dimmed
        // window, and Settings hide what they point at.
        if !shortcut_hints::is_hint_modifier(&event.modifiers) || self.is_overlay_open(window, cx) {
            self.hint_task = None;
            shortcut_hints::set_shown(false, window, cx);
            return;
        }
        if self.hint_task.is_some() || shortcut_hints::is_shown(cx) {
            return;
        }
        self.hint_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(shortcut_hints::SHOW_DELAY)
                .await;
            this.update_in(cx, |this, window, cx| {
                this.hint_task = None;
                shortcut_hints::set_shown(true, window, cx);
            })
            .ok();
        }));
    }

    fn open_server_by_id(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_entry(id).ok());
        let Some(entry) = entry else {
            self.forget_pending_snippet(id, cx);
            return;
        };
        self.open_server(entry, window, cx);
    }

    /// Connect again to every host that was open when flint last closed.
    fn reopen_tabs(&mut self, open_tabs: OpenTabs, window: &mut Window, cx: &mut Context<Self>) {
        if open_tabs.hosts.is_empty() {
            return;
        }
        tracing::info!(
            count = open_tabs.hosts.len(),
            "reopening the tabs of the last run"
        );
        for id in &open_tabs.hosts {
            let entry = self
                .vault_state
                .read(cx)
                .manager()
                .and_then(|vm| vm.get_entry(*id).ok());
            // Deleted since then, here or on another device.
            let Some(entry) = entry else {
                continue;
            };
            self.connect_with_prompt(entry, ConnectIntent::OpenTab, window, cx);
        }
        let front = open_tabs
            .active_host()
            .and_then(|id| self.tab_index_for_host(&id.to_string(), cx));
        match front {
            Some(idx) => self.change_active_tab(idx, cx),
            None => self.show_all_servers(cx),
        }
    }

    /// Connect to an address typed into the palette. A host that is already
    /// saved is opened as is; a new one is saved first (agent auth), so host
    /// key trust, recents and reconnect work the same as for any other host.
    fn quick_connect(&mut self, target: &SshTarget, window: &mut Window, cx: &mut Context<Self>) {
        // Every early return below leaves no session to take the focus the
        // palette had, so hand it back first.
        self.focus_handle.focus(window, cx);
        let Some(user) = target.user.clone() else {
            return;
        };
        let port = target.port.unwrap_or(22);
        let entries = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_entries().ok())
            .unwrap_or_default();

        if let Some(id) = find_saved_host(&entries, &user, &target.host, port) {
            self.open_server_by_id(id, window, cx);
            return;
        }

        // A jump host that is not saved has no credentials to connect with.
        // Going direct instead would be a different route than the one asked for.
        let jump_host = match &target.jump {
            None => None,
            Some(jump) => match find_saved_jump_host(&entries, jump) {
                Some(id) => Some(id),
                None => {
                    tracing::warn!(host = %target.host, jump = %jump, "quick connect: jump host is not saved");
                    self.set_error(
                        trf!(
                            "Jump host \u{201C}{jump}\u{201D} is not saved. Add it first.",
                            jump = jump
                        ),
                        cx,
                    );
                    return;
                }
            },
        };

        let entry = quick_connect_entry(user, target.host.clone(), port, jump_host);
        let result = self.vault_state.update(cx, |vs, cx| {
            let r = vs.manager_mut().map(|vm| vm.add_entry(entry.clone()));
            cx.notify();
            r
        });
        match result {
            Some(Ok(())) => {}
            Some(Err(e)) => {
                tracing::error!(?e, host = %entry.host, "quick connect: failed to save host");
                self.set_error(
                    trf!(
                        "Could not save {host}: {error}",
                        host = entry.host,
                        error = tr_error(&e)
                    ),
                    cx,
                );
                return;
            }
            None => return,
        }

        tracing::info!(host = %entry.host, user = %entry.username, port, "quick connect: host saved");
        let label = entry.label.clone();
        self.open_server(entry, window, cx);
        self.set_status(trf!("Saved as {label}", label = label), cx);
    }

    fn show_all_servers(&mut self, cx: &mut Context<Self>) {
        self.change_active_tab(self.tabs.len(), cx);
    }

    /// Show the tab, also when the grid is on screen.
    fn change_active_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.is_grid_shown) {
            self.grid.update(cx, |grid, cx| grid.hide(cx));
        }
        self.is_files_shown = false;
        self.set_front_tab(idx, cx);
    }

    /// The tab that commands go to. The grid stays on screen, and decides about its
    /// terminals itself.
    fn set_front_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.active_tab = idx;
        if self.is_grid_shown {
            // The grid hears of a new or closed tab first.
            self.sync_session_states(cx);
            self.active_tab = self.tab_of_active_tile(cx).unwrap_or(idx);
        } else {
            for (ix, session) in self.tabs.iter().enumerate() {
                session.update(cx, |session, cx| {
                    session.set_in_front(ix == idx, cx);
                    session.unseen.set_shown(ix == idx);
                });
            }
        }
        let front = self.tabs.get(self.active_tab);
        let active_id = front.map(|s| s.read(cx).server_id.clone());
        self.sidebar
            .update(cx, |s, cx| s.set_active_server(active_id, cx));
        self.sync_session_states(cx);
        self.remember_open_tabs(cx);
        self.scroll_to_front_tab(cx);
        cx.notify();
    }

    /// Every change of the tabs passes through `set_front_tab`, so this
    /// writes the file on each one. It is a few hundred bytes.
    fn remember_open_tabs(&self, cx: &App) {
        if self.tabs_owed_after_unlock.is_some() {
            return;
        }
        let host_of =
            |session: &Entity<ServerSession>| Uuid::parse_str(&session.read(cx).server_id).ok();
        // Local tabs are not saved, so the front one is counted among the hosts only.
        let hosts: Vec<Uuid> = self.tabs.iter().filter_map(host_of).collect();
        let active = self
            .tabs
            .get(self.active_tab)
            .and_then(host_of)
            .and_then(|id| hosts.iter().position(|host| *host == id))
            .unwrap_or(hosts.len());
        let open_tabs = OpenTabs { hosts, active };
        if let Err(e) = open_tabs.save() {
            tracing::warn!(?e, "failed to save the open tabs");
        }
    }

    /// Push each session's connection state to the sidebar and the all-servers
    /// grid, which show it next to the host.
    fn sync_session_states(&mut self, cx: &mut Context<Self>) {
        let shown_tabs: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| !is_host_hidden(&tab.read(cx).server_id, cx))
            .cloned()
            .collect();
        self.grid
            .update(cx, |grid, cx| grid.set_sessions(&shown_tabs, cx));
        let grid_row = GridRow {
            is_shown: self.is_grid_shown,
            terminal_count: self.grid.read(cx).terminal_count(),
        };
        let grid_row = (grid_row.is_shown || grid_row.terminal_count > 1).then_some(grid_row);
        // In tab order, so the sidebar's OPEN zone does not reshuffle as
        // sessions come and go.
        let mut sessions: Vec<(String, HostStatus)> = Vec::with_capacity(self.tabs.len());
        let mut connected_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut unseen = std::collections::HashMap::new();
        for s in &self.tabs {
            let sess = s.read(cx);
            let id = sess.server_id.clone();
            if is_host_hidden(&id, cx) {
                continue;
            }
            if sess.unseen.has_unseen {
                unseen.insert(id.clone(), sess.finished_status(cx));
            }
            let status = session_status(sess);
            if status == HostStatus::Connected {
                connected_ids.insert(id.clone());
            }
            sessions.push((id, status));
        }
        self.sidebar.update(cx, |s, cx| {
            s.set_sessions(sessions, cx);
            s.set_grid_row(grid_row, cx);
            s.set_files_shown(self.is_files_shown, cx);
            s.set_unseen_sessions(unseen, cx);
        });
        self.servers_view
            .update(cx, |s, cx| s.set_connected_ids(connected_ids, cx));
        if let Some(settings) = &self.settings_view {
            settings.update(cx, |settings, cx| settings.set_sessions(&self.tabs, cx));
        }
    }

    /// Settings edited on another device: applied, offered in a banner, or only noted.
    fn follow_synced_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = self
            .vault_state
            .read(cx)
            .manager()
            .map(|vault| vault.synced_settings().cloned())
        else {
            return;
        };
        let own_device = settings_sync::own_device_id(cx);
        let prefs = cx.global::<Preferences>();
        let is_local_default = settings_sync::portable_json(prefs)
            == settings_sync::portable_json(&Preferences::default());
        let decision = settings_sync::decide(
            remote.as_ref(),
            own_device,
            prefs.applied_settings_version,
            prefs.is_settings_auto_applied,
            is_local_default,
            |remote| {
                settings_sync::changed_labels(
                    prefs,
                    &remote.json,
                    settings_sync::is_same_os(remote),
                    settings_sync::font_check(cx),
                )
            },
        );
        let Some(remote) = remote else {
            if decision == Decision::Seed {
                SyncService::global(cx).update(cx, |service, cx| service.seed_settings(cx));
            }
            return;
        };
        match decision {
            Decision::Nothing | Decision::Seed => {}
            Decision::MarkApplied => settings_sync::mark_applied(remote.version, cx),
            Decision::ApplySilently => {
                tracing::info!(device = %remote.device_name, "applying settings from another device");
                apply_synced_settings(&remote, window, cx);
            }
            Decision::Offer {
                device_name,
                labels,
            } => {
                if self.offered_settings_version == Some(remote.version) {
                    return;
                }
                self.offered_settings_version = Some(remote.version);
                let message = trf!(
                    "Settings changed on {device_name}: {settings}",
                    device_name = device_name,
                    settings = labels.join(", ")
                );
                show_synced_settings_toast(message, remote, window, cx);
            }
        }
    }

    /// A host whose team vault was lost goes on under a new id. Move the
    /// open sessions over to it, or the host would show as closed in the
    /// lists and a click on it would connect a second time.
    fn follow_renamed_hosts(&mut self, cx: &mut Context<Self>) {
        let renamed: Vec<(Entity<ServerSession>, String)> = {
            let Some(vault) = self.vault_state.read(cx).manager() else {
                return;
            };
            self.tabs
                .iter()
                .filter_map(|session| {
                    let id = Uuid::parse_str(&session.read(cx).server_id).ok()?;
                    let current = vault.current_id(id);
                    (current != id).then(|| (session.clone(), current.to_string()))
                })
                .collect()
        };
        if renamed.is_empty() {
            return;
        }
        for (session, id) in renamed {
            tracing::info!(host = %id, "open session follows its host to a new id");
            session.update(cx, |session, _| session.server_id = id);
        }
        self.set_front_tab(self.active_tab, cx);
    }

    /// An open session shows its host's new colour at once. While the vault is locked it
    /// keeps the one it had.
    fn follow_host_colors(&mut self, cx: &mut Context<Self>) {
        if self.vault_state.read(cx).manager().is_none() {
            return;
        }
        let colors = crate::ui::host_color::all(&self.vault_state, cx);
        for session in &self.tabs {
            session.update(cx, |session, cx| {
                let id = Uuid::parse_str(&session.server_id).ok();
                let color = id.and_then(|id| colors.get(&id).copied());
                if session.color != color {
                    session.color = color;
                    cx.notify();
                }
            });
        }
    }

    fn reconnect_server_by_id(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.tab_index_for_host(&id.to_string(), cx) else {
            return;
        };
        let session = self.tabs[idx].clone();
        self.reconnect_session_asking(&session, window, cx);
    }

    fn close_server_by_id(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(idx) = self.tab_index_for_host(&id.to_string(), cx) {
            self.close_tab_asking(idx, window, cx);
        }
    }

    /// Persist the recency timestamp the sidebar uses to order recent hosts.
    /// Best-effort: a write failure is logged, never surfaced.
    fn record_open(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, cx| {
            let r = vs.manager_mut().map(|vm| vm.touch_entry_opened(id));
            cx.notify();
            r
        });
        if let Some(Err(e)) = result {
            tracing::warn!(?e, "failed to record host open time");
        }
        self.save_vault_soon(cx);
    }

    /// Write the small vault changes a moment after the last one.
    fn save_vault_soon(&mut self, cx: &mut Context<Self>) {
        self.vault_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(VAULT_SAVE_DELAY).await;
            this.update(cx, |this, cx| this.save_vault_now(cx)).ok();
        }));
    }

    fn save_vault_now(&mut self, cx: &mut Context<Self>) {
        self.vault_save_task = None;
        let result = self
            .vault_state
            .update(cx, |vs, _| vs.manager_mut().map(|vm| vm.save_pending()));
        if let Some(Err(e)) = result {
            tracing::warn!(?e, "failed to save the vault");
        }
    }

    /// Persist the per-server recency the command palette uses to surface
    /// recently-used snippets. Best-effort: a write failure is logged only.
    fn record_snippet_used(&mut self, snippet_id: Uuid, server_id: Uuid, cx: &mut Context<Self>) {
        let result = self.vault_state.update(cx, |vs, _| {
            let vm = vs.manager_mut()?;
            // A host's own snippet keeps no run history.
            vm.get_snippet(snippet_id).ok()?;
            Some(vm.touch_snippet_used(snippet_id, server_id))
        });
        if let Some(Err(e)) = result {
            tracing::warn!(?e, "failed to record snippet usage");
        }
    }

    fn open_server(&mut self, entry: ServerEntry, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = entry.id.to_string();

        // Bump recency (covers both opening fresh and re-activating an
        // existing tab) so the sidebar's RECENT zone reflects real usage.
        self.record_open(entry.id, cx);

        // Single-open guard: activate existing tab if already open.
        if let Some(idx) = self.tab_index_for_host(&server_id, cx) {
            self.reconnected.remove(&entry.id);
            self.change_active_tab(idx, cx);
            return;
        }

        self.connect_with_prompt(entry, ConnectIntent::OpenTab, window, cx);
    }

    /// Resolve the host's credential, asking for a key passphrase when one
    /// is needed, then connect for `intent`.
    fn connect_with_prompt(
        &mut self,
        entry: ServerEntry,
        intent: ConnectIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let credential = match self.vault_state.read(cx).manager() {
            Some(vm) => route::target_credential(vm, &entry),
            None => {
                if matches!(intent, ConnectIntent::OpenTab) {
                    self.forget_pending_snippet(entry.id, cx);
                }
                self.set_error(tr("The vault is locked.").to_string(), cx);
                return;
            }
        };
        let credential = match credential {
            Ok(credential) => credential,
            // The answer goes into the credential, so reconnects do not ask again.
            Err(CredentialIssue::Passphrase {
                key_name,
                pem,
                certificate,
                issue,
            }) => {
                self.show_passphrase_prompt(
                    entry,
                    intent,
                    key_name,
                    pem,
                    certificate,
                    issue,
                    window,
                    cx,
                );
                return;
            }
            Err(CredentialIssue::KeyMissing) => {
                if matches!(intent, ConnectIntent::OpenTab) {
                    self.forget_pending_snippet(entry.id, cx);
                }
                self.set_error(
                    tr("SSH key not found. Reassign it in Settings.").to_string(),
                    cx,
                );
                return;
            }
        };

        self.finish_connect(entry, credential, intent, window, cx);
    }

    /// The credential is in hand: open the tab, or attach the host to the
    /// left pane of the session that asked.
    fn finish_connect(
        &mut self,
        entry: ServerEntry,
        credential: AuthCredential,
        intent: ConnectIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(intent, ConnectIntent::OpenTab) {
            self.launch_session(entry, credential, window, cx);
            return;
        }
        let route = match self.build_route(&entry, credential, cx) {
            Ok(route) => route,
            Err(message) => {
                tracing::warn!(host = %entry.label, message, "cannot build the route of a file pane");
                self.set_error(tr_error(message), cx);
                return;
            }
        };
        let info = connection_info(&entry);
        // Whether it may switch is asked again: a transfer may have started,
        // or the tab been closed, while the passphrase dialog was up.
        match intent {
            ConnectIntent::OpenTab => {}
            ConnectIntent::AttachLeft(session) => {
                let Some(session) = session.upgrade() else {
                    return;
                };
                if let Some(refusal) = session.read(cx).left_switch_refusal(cx) {
                    self.set_error(refusal, cx);
                    return;
                }
                session.update(cx, |session, cx| session.connect_peer(info, route, cx));
            }
            ConnectIntent::FilesPane(pane) => {
                if let Some(refusal) = self.files_view.read(cx).switch_refusal(pane) {
                    self.set_error(refusal, cx);
                    return;
                }
                self.record_open(entry.id, cx);
                self.files_view
                    .update(cx, |files, cx| files.connect(pane, info, route, cx));
            }
        }
    }

    /// Modal asking for an encrypted key's passphrase before connecting.
    /// The answer is checked against the PEM here, so a wrong one keeps the
    /// dialog open instead of failing at the server.
    fn show_passphrase_prompt(
        &mut self,
        entry: ServerEntry,
        intent: ConnectIntent,
        key_name: String,
        pem: Zeroizing<String>,
        certificate: Option<String>,
        issue: crate::ssh::KeyIssue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = format!("{}@{}", entry.username, entry.host);
        let initial_error = matches!(issue, crate::ssh::KeyIssue::WrongPassphrase)
            .then(|| tr("The saved passphrase no longer decrypts this key.").to_string());
        let view =
            cx.new(|cx| PassphrasePromptView::new(key_name, target, initial_error, window, cx));

        cx.subscribe_in(
            &view,
            window,
            move |this, view, event, window, cx| match event {
                PassphrasePromptEvent::Submitted(passphrase) => {
                    if crate::ssh::check_key_passphrase(&pem, Some(passphrase.as_str())).is_some() {
                        view.update(cx, |v, cx| {
                            v.set_error(tr("Wrong passphrase.").to_string(), cx);
                        });
                        return;
                    }
                    window.close_dialog(cx);
                    let credential = AuthCredential::PrivateKey {
                        pem: pem.clone(),
                        passphrase: Some(passphrase.clone()),
                        certificate: certificate.clone(),
                    };
                    this.finish_connect(entry.clone(), credential, intent.clone(), window, cx);
                }
                PassphrasePromptEvent::Cancelled => {
                    if matches!(intent, ConnectIntent::OpenTab) {
                        this.forget_pending_snippet(entry.id, cx);
                    }
                    window.close_dialog(cx);
                }
            },
        )
        .detach();

        let view_for_dialog = view.clone();
        window.open_dialog(&mut *cx, move |dialog, _, cx| {
            dialog_chrome(dialog)
                .w(scaled_px(DIALOG_NARROW, cx))
                .child(view_for_dialog.clone())
        });
    }

    /// Open sessions reconnect with the certificate the key has now.
    fn push_certificate_to_sessions(&self, key_id: Uuid, cx: &App) {
        let vault = self.vault_state.read(cx).manager();
        let Some(key) = vault.and_then(|vault| vault.get_key(key_id).ok()) else {
            return;
        };
        for session in &self.tabs {
            let session = session.read(cx);
            let peer_route = session.peer.as_ref().map(|peer| &peer.route);
            for route in std::iter::once(&session.route).chain(peer_route) {
                let mut route = route.lock().expect("route mutex");
                route.set_certificate(&key.pem, key.certificate.as_deref());
            }
        }
    }

    fn go_to_terminal_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session_on_screen() {
            session.update(cx, |session, cx| session.go_to_terminal_folder(cx));
        }
    }

    /// The answer goes to sudo and is kept nowhere.
    fn show_sudo_prompt(
        &mut self,
        session: Entity<ServerSession>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let info = &session.read(cx).conn_info;
        let target = format!("{}@{}", info.username, info.host);
        let view = cx.new(|cx| PassphrasePromptView::for_sudo(target, error, window, cx));
        cx.subscribe_in(&view, window, move |_, _, event, window, cx| {
            window.close_dialog(cx);
            if let PassphrasePromptEvent::Submitted(password) = event {
                let password = password.clone();
                session.update(cx, |session, cx| session.open_as_root(Some(password), cx));
            }
        })
        .detach();

        window.open_dialog(&mut *cx, move |dialog, _, cx| {
            dialog_chrome(dialog)
                .w(scaled_px(DIALOG_NARROW, cx))
                .child(view.clone())
        });
    }

    fn ask_to_leave_root(
        &mut self,
        session: &Entity<ServerSession>,
        failed: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let question = Question {
            title: tr("Go back to the normal user?").into(),
            message: trf!(
                "Not saved on the host: {files}. Your version stays on this computer.",
                files = failed.join(", ")
            )
            .into(),
            preview: None,
            confirm_label: tr("Go back").into(),
            is_danger: false,
        };
        let browser = session.read(cx).browser.as_ref().map(Entity::downgrade);
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            if let Some(browser) = browser.as_ref().and_then(WeakEntity::upgrade) {
                browser.update(cx, |browser, cx| browser.leave_root(true, cx));
            }
        });
    }

    /// The path this session will connect over, with the credential for `entry` already
    /// resolved (and possibly prompted for) by the caller.
    fn build_route(
        &self,
        entry: &ServerEntry,
        credential: AuthCredential,
        cx: &App,
    ) -> Result<SshRoute, String> {
        // Bail rather than fall back: a route built without the vault would
        // quietly skip both the bastions and the proxy and dial the target
        // straight from this network.
        let vault = self.vault_state.read(cx);
        let Some(vm) = vault.manager() else {
            return Err(tr("The vault is locked.").to_string());
        };
        route::route_for(vm, entry, credential)
    }

    fn launch_session(
        &mut self,
        entry: ServerEntry,
        credential: AuthCredential,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = match self.build_route(&entry, credential, cx) {
            Ok(route) => route,
            Err(message) => {
                tracing::warn!(host = %entry.label, message, "cannot build the connection route");
                self.forget_pending_snippet(entry.id, cx);
                self.set_error(tr_error(message), cx);
                return;
            }
        };

        let conn_info = connection_info(&entry);
        // Seed the browser with the folders last shown for this host (persisted
        // together), so a restart or fresh open lands back where the user was.
        let initial_restore = match (entry.last_local_dir.clone(), entry.last_remote_dir.clone()) {
            (Some(local), Some(remote)) => Some(RestorePaths { local, remote }),
            _ => None,
        };
        // The session keeps the forwards itself, so it can start the
        // auto-start ones again on every reconnect without the vault.
        let is_team_host = self
            .vault_state
            .read(cx)
            .manager()
            .is_some_and(|vm| vm.is_team_record(entry.id));
        let mut forwards = forward_runtimes(&entry, is_team_host);
        let previous = self.reconnected.remove(&entry.id).unwrap_or_default();
        forwards = with_session_only(forwards, &previous.forwards);
        carry_forwards(&mut forwards, &previous.forwards);
        // Only the open it was asked with: another host's connect drops it.
        if let Some((host, id)) = self.pending_forward.take().filter(|(h, _)| *h == entry.id) {
            tracing::debug!(%host, forward = %id, "starting a forward with the connection");
            for forward in forwards.iter_mut().filter(|forward| forward.spec.id == id) {
                forward.is_wanted = true;
            }
        }
        let (color, is_tmux) = (entry.color, entry.is_tmux);
        let os = entry.os.clone();
        drop(entry);

        let file_associations = self.file_associations.clone();
        let session = cx.new(|cx| {
            let mut session = ServerSession::start_connect(
                conn_info,
                route,
                initial_restore,
                forwards,
                file_associations,
                self.vault_state.clone(),
                cx,
            );
            session.can_offer_password = !is_team_host;
            session.color = color;
            session.os = os;
            session.tmux.is_on = is_tmux;
            session.tmux.reopen = previous.tmux_sessions;
            session.old_screens = previous.screens;
            if let Some(is_hidden) = previous.is_sftp_hidden {
                session.is_sftp_hidden = is_hidden;
            }
            session
        });

        self.add_session_tab(session, window, cx);
        self.show_pending_files(cx);
    }

    /// Show `session` in a tab of its own and follow what it reports.
    fn add_session_tab(
        &mut self,
        session: Entity<ServerSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(
            &session,
            window,
            |this, session_entity, event, window, cx| match event {
                ServerSessionEvent::StatusChanged(msg) => {
                    this.set_status(msg.clone(), cx);
                    this.sync_session_states(cx);
                }
                ServerSessionEvent::Progress { text, is_task } => {
                    // The tab in front has a line of its own for its transfers.
                    let is_in_view = *is_task
                        && this.settings_view.is_none()
                        && this.session_on_screen() == Some(session_entity);
                    if !this.is_status_error && !is_in_view {
                        this.set_status(text.clone(), cx);
                    }
                }
                ServerSessionEvent::Failed(msg) => {
                    this.set_error(msg.clone(), cx);
                    this.sync_session_states(cx);
                }
                ServerSessionEvent::Connected { elapsed } => {
                    // Without a figure the status is cleared, so a stale message
                    // from before the connect does not stay up.
                    let status = match elapsed {
                        Some(elapsed) => connect_time_message(
                            session_entity.read(cx).conn_info.display_name(),
                            *elapsed,
                        ),
                        None => String::new(),
                    };
                    this.set_status(status, cx);
                    this.sync_session_states(cx);
                    this.try_drain_pending_snippet(cx);
                    this.try_drain_pending_key(cx);
                    this.run_startup_snippet(session_entity, cx);
                }
                ServerSessionEvent::ConflictDetected => {
                    let is_active = this.session_on_screen() == Some(session_entity);
                    // A dialog opened behind the lock screen would take focus from
                    // the password field. The conflict stays pending on the session
                    // and `resume_after_unlock` shows it.
                    if is_active && !this.is_vault_locked(cx) {
                        this.open_conflict_dialog(session_entity.clone(), cx);
                    }
                }
                ServerSessionEvent::TransferConflict => {
                    let is_active = this.session_on_screen() == Some(session_entity);
                    // Same as above: nothing may open behind the lock screen.
                    if is_active && !this.is_vault_locked(cx) {
                        this.open_transfer_conflict_dialog(session_entity.clone(), cx);
                    }
                }
                ServerSessionEvent::SudoPasswordNeeded { error } => {
                    let is_active = this.session_on_screen() == Some(session_entity);
                    if is_active && !this.is_vault_locked(cx) {
                        this.show_sudo_prompt(session_entity.clone(), error.clone(), window, cx);
                        return;
                    }
                    let host = session_entity.read(cx).conn_info.display_name();
                    let message = trf!(
                        "The files on {host} are not open as root: sudo asks for a password. Open them as root again.",
                        host = host
                    );
                    this.set_error(message, cx);
                }
                ServerSessionEvent::LeaveRootQuestion { failed } => {
                    this.ask_to_leave_root(session_entity, failed, window, cx);
                }
                ServerSessionEvent::PickerRequested { extension, local } => {
                    if this.is_vault_locked(cx) {
                        this.picker_owed_after_unlock = Some((extension.clone(), local.clone()));
                    } else {
                        this.show_picker_for(extension.clone(), local.clone(), cx);
                    }
                }
                ServerSessionEvent::OsDetected(os) => {
                    let server_id = session_entity.read(cx).server_id.clone();
                    if let Ok(id) = Uuid::parse_str(&server_id) {
                        let os = os.clone();
                        let result = this.vault_state.update(cx, |vs, cx| {
                            let r = vs.manager_mut().map(|vm| vm.set_entry_os(id, os));
                            cx.notify();
                            r
                        });
                        if let Some(Err(e)) = result {
                            tracing::warn!(?e, "failed to persist detected OS");
                        }
                        this.save_vault_soon(cx);
                    }
                }
                ServerSessionEvent::HostKeyAccepted {
                    entry_id,
                    fingerprint,
                } => {
                    // The key belongs to the hop that presented it, which on a
                    // jumped session is often a bastion, not the tab's host.
                    this.save_host_key(entry_id, fingerprint, cx);
                }
                ServerSessionEvent::LeftSourcePickerRequested => {
                    this.show_left_source_picker(session_entity, window, cx);
                }
                ServerSessionEvent::PathsChanged { local, remote } => {
                    let server_id = session_entity.read(cx).server_id.clone();
                    if let Ok(id) = Uuid::parse_str(&server_id) {
                        let (local, remote) = (local.clone(), remote.clone());
                        let result = this.vault_state.update(cx, |vs, _| {
                            vs.manager_mut()
                                .map(|vm| vm.set_entry_last_dirs(id, local, remote))
                        });
                        if let Some(Err(e)) = result {
                            tracing::warn!(?e, "failed to persist last SFTP folders");
                        }
                        this.save_vault_soon(cx);
                    }
                }
                ServerSessionEvent::TransferFinished {
                    name,
                    kind,
                    route,
                    outcome,
                } => {
                    this.notify_transfer_finished(
                        session_entity,
                        name,
                        *kind,
                        route.as_deref(),
                        outcome,
                        window,
                        cx,
                    );
                }
                ServerSessionEvent::TransferBatchFinished(batch) => {
                    this.show_transfer_toast(session_entity, batch, window, cx);
                }
                ServerSessionEvent::CloseRequested => {
                    if let Some(idx) = this.tabs.iter().position(|s| s == session_entity) {
                        this.close_tab_asking(idx, window, cx);
                    }
                }
                ServerSessionEvent::ReconnectRequested => {
                    this.reconnect_session_asking(session_entity, window, cx);
                }
                ServerSessionEvent::UnseenOutput => this.sync_session_states(cx),
                ServerSessionEvent::LongCommandEnded {
                    terminal,
                    exit,
                    duration,
                } => this.notify_command_ended(terminal, *exit, *duration, window, cx),
                ServerSessionEvent::MarksSetupRequested => {
                    session_entity.update(cx, |session, cx| session.ask_to_set_up_marks(window, cx))
                }
                ServerSessionEvent::ConnectionStateChanged => {
                    this.sync_session_states(cx);
                    // A snippet queued for a host that could not be reached must
                    // not fire on some later connect the user no longer links to it.
                    let session = session_entity.read(cx);
                    let is_waiting_on_failed = session.has_connect_failure()
                        && this
                            .pending_snippet_for_server
                            .as_ref()
                            .is_some_and(|(server_id, _)| *server_id == session.server_id);
                    if is_waiting_on_failed {
                        this.pending_snippet_for_server = None;
                    }
                    let is_key_waiting_on_failed = session.has_connect_failure()
                        && this
                            .pending_key_for_server
                            .as_ref()
                            .is_some_and(|(server_id, _)| *server_id == session.server_id);
                    if is_key_waiting_on_failed {
                        this.pending_key_for_server = None;
                        this.set_error(
                            tr("The key was not added: the host could not be reached.").into(),
                            cx,
                        );
                    }
                    cx.notify();
                }
                ServerSessionEvent::RunSnippet(snippet_id) => {
                    this.run_snippet_on_session(*snippet_id, session_entity, cx);
                }
                ServerSessionEvent::EditRequested { entry_id } => {
                    if let Ok(id) = Uuid::parse_str(entry_id) {
                        this.show_edit_form(id, window, cx);
                    }
                }
                ServerSessionEvent::PasswordAccepted { entry_id, password } => {
                    if let Ok(id) = Uuid::parse_str(entry_id) {
                        let result = this.vault_state.update(cx, |vs, cx| {
                            let r = vs
                                .manager_mut()
                                .map(|vm| vm.set_entry_password(id, password));
                            cx.notify();
                            r
                        });
                        if let Some(Err(e)) = result {
                            tracing::warn!(?e, "failed to save the new password");
                            this.set_error(tr("Could not save the new password").to_string(), cx);
                        }
                    }
                }
            },
        )
        .detach();

        // One that replaces a session with tiles in the grid comes back there.
        let is_in_grid = self.grid.read(cx).is_waiting_for(&session, cx);
        self.tabs.push(session);
        let idx = self.tabs.len() - 1;
        if is_in_grid && self.is_grid_shown {
            self.set_front_tab(idx, cx);
        } else {
            self.change_active_tab(idx, cx);
        }
    }

    /// A tab with a shell on this computer.
    fn open_local_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = match crate::local_shell::open_local_shell(24, 80, None) {
            Ok(shell) => shell,
            Err(e) => {
                tracing::warn!(%e, "could not open a local terminal");
                self.set_error(
                    trf!(
                        "Could not open a local terminal: {error}",
                        error = tr_error(&e)
                    ),
                    cx,
                );
                return;
            }
        };
        let file_associations = self.file_associations.clone();
        let vault_state = self.vault_state.clone();
        let session =
            cx.new(|cx| ServerSession::start_local(shell, file_associations, vault_state, cx));
        self.add_session_tab(session, window, cx);
        self.sync_session_states(cx);
    }

    /// Replace a dead session with a fresh connection to the same server.
    fn reconnect_session(
        &mut self,
        session: &Entity<ServerSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // There is nothing to reconnect: the tab would close and not come back.
        if session.read(cx).is_local {
            return;
        }
        // A fresh connection needs the entry from the vault. Closing the tab
        // now would lose it for good, so it waits for `resume_after_unlock`.
        if self.is_vault_locked(cx) {
            let session = session.downgrade();
            if !self.sessions_owed_reconnect.contains(&session) {
                self.sessions_owed_reconnect.push(session);
            }
            return;
        }

        // Drop the dead session, then re-open the server fresh. Closing first
        // is required: open_server's single-open guard would otherwise just
        // re-activate this dead tab instead of connecting.
        let server_id = session.read(cx).server_id.clone();
        let screens = session.update(cx, |session, cx| session.take_screens_for_new_tab(cx));
        let old = session.read(cx);
        let replaced = ReplacedSession {
            is_sftp_hidden: Some(old.is_sftp_hidden),
            screens,
            forwards: old.forwards.clone(),
            tmux_sessions: old.tmux_numbers(cx).into_iter().flatten().collect(),
        };
        self.grid
            .update(cx, |grid, cx| grid.keep_for_reconnect(session, cx));
        if let Some(idx) = self.tabs.iter().position(|s| s == session) {
            self.remove_tab(idx, cx);
        }
        if let Ok(id) = Uuid::parse_str(&server_id) {
            self.reconnected.insert(id, replaced);
            self.open_server_by_id(id, window, cx);
        }
    }

    /// `reconnect_session`, after a question when the connection still works.
    /// A dead one, from the "connection lost" card or a wake-up, reconnects at once.
    fn reconnect_session_asking(
        &mut self,
        session: &Entity<ServerSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !session.read(cx).is_live(cx) {
            self.reconnect_session(session, window, cx);
            return;
        }
        let weak = session.downgrade();
        let is_settled = self.settle_editors(
            std::slice::from_ref(session),
            move |this, window, cx| {
                if let Some(session) = weak.upgrade() {
                    this.reconnect_session_asking(&session, window, cx);
                }
            },
            window,
            cx,
        );
        if !is_settled {
            return;
        }
        let live = session.read(cx);
        let host = live.conn_info.display_name();
        let terminals = trn!(
            live.terminals.len(),
            "{count} terminal",
            "{count} terminals"
        );
        let message = match live.transfers.len() {
            0 => trf!(
                "{host} is still connected. Reconnecting closes {terminals}.",
                host = host,
                terminals = terminals
            ),
            transfers => trf!(
                "{host} is still connected. Reconnecting closes {terminals} and stops {transfers}.",
                host = host,
                terminals = terminals,
                transfers = trn!(
                    transfers,
                    "{count} running transfer",
                    "{count} running transfers"
                )
            ),
        };
        let question = Question {
            title: tr("Reconnect?").into(),
            message: message.into(),
            preview: None,
            confirm_label: tr("Reconnect").into(),
            is_danger: true,
        };
        let session = session.downgrade();
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                let tab = this.tabs.iter().find(|s| s.downgrade() == session).cloned();
                if let Some(session) = tab {
                    this.reconnect_session(&session, window, cx);
                }
            })
            .ok();
        });
    }

    /// Report a finished transfer to the user when they are looking at another
    /// app: bounce the dock icon and post a system notification. All of a
    /// session's notifications share one tag, so a burst of finishing transfers
    /// replaces itself instead of stacking up a pile of banners.
    fn notify_transfer_finished(
        &self,
        session: &Entity<ServerSession>,
        name: &str,
        kind: TransferKind,
        route: Option<&str>,
        outcome: &TransferOutcome,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // Cancelling is something the user just did on purpose, and a visible
        // window already shows the result in the tasks popover.
        if window.is_window_active() || matches!(outcome, TransferOutcome::Canceled) {
            return;
        }

        let session = session.read(cx);
        let is_failed = matches!(outcome, TransferOutcome::Failed(_));
        let title = transfer_notification_title(kind, is_failed);
        let body = match outcome {
            TransferOutcome::Failed(error) => format!("{name}: {}", tr_error(error)),
            _ => format!(
                "{name} · {}",
                route.unwrap_or(session.conn_info.display_name())
            ),
        };
        let tag = format!("flint.transfer.{}", session.server_id);

        window.request_attention();
        cx.show_system_notification(SystemNotification {
            tag: tag.into(),
            title: title.into(),
            body: body.into(),
            actions: Vec::new(),
        });
    }

    /// One toast for a run of transfers; a click shows the session's tasks.
    fn show_transfer_toast(
        &self,
        session: &Entity<ServerSession>,
        batch: &TransferBatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (this, session) = (cx.weak_entity(), session.downgrade());
        let message: gpui::SharedString = batch.message().into();
        let toast = if batch.has_failed() {
            // One line: a click shows the whole reason.
            Notification::new()
                .with_type(NotificationType::Error)
                .autohide(false)
                .content(move |_, _, _| div().truncate().child(message.clone()).into_any_element())
        } else {
            Notification::success(message)
        };
        // Away from the header's buttons and from the tasks popover, which open at the top.
        let toast = toast
            .placement(gpui::Anchor::BottomRight)
            .py(TOAST_PADDING)
            .on_click(move |_, window, cx| {
                this.update(cx, |this, cx| this.show_transfers(&session, window, cx))
                    .ok();
            });
        window.push_notification(toast, cx);
    }

    fn show_transfers(
        &mut self,
        session: &WeakEntity<ServerSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = session.clone();
        if !self.tabs.iter().any(|tab| tab.downgrade() == session) {
            return;
        }
        self.leave_settings_for(window, cx, move |this, window, cx| {
            let Some(session) = session.upgrade() else {
                return;
            };
            let Some(idx) = this.tabs.iter().position(|tab| *tab == session) else {
                return;
            };
            this.set_active_tab(idx, window, cx);
            session.update(cx, |session, cx| {
                if !session.tasks_open {
                    session.toggle_tasks(cx);
                }
            });
        });
    }

    /// The user just saved an edit to `id`. Sessions that could not connect
    /// because of that entry try again with the new settings.
    fn reconnect_failed_sessions(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let entry_id = id.to_string();
        let failed: Vec<_> = self
            .tabs
            .iter()
            .filter(|session| session.read(cx).has_connect_failure_for(&entry_id))
            .cloned()
            .collect();
        if failed.is_empty() {
            return;
        }
        // Reopening a session selects its new tab. An edit made from the
        // sidebar must not pull the user away from the tab they are on.
        let active_before = self
            .tabs
            .get(self.active_tab)
            .map(|session| session.read(cx).server_id.clone());
        let was_files_shown = self.is_files_shown;
        for session in failed {
            self.reconnect_session(&session, window, cx);
        }
        let Some(active_before) = active_before else {
            match was_files_shown {
                true => self.show_files(window, cx),
                false => self.show_all_servers(cx),
            }
            return;
        };
        if let Some(idx) = self.tab_index_for_host(&active_before, cx) {
            self.set_front_tab(idx, cx);
        }
    }

    /// Let every open server session react to the machine waking up.
    fn retry_sessions_after_wake(&mut self, cx: &mut Context<Self>) {
        SyncService::global(cx).update(cx, |service, _| service.refresh_soon());
        for session in self.tabs.clone() {
            session.update(cx, |session, cx| session.retry_after_wake(cx));
        }
        self.files_view
            .update(cx, |files, cx| files.retry_after_wake(cx));
    }

    /// Before the app quits. The answers come when the servers are done with the transfers.
    fn keep_transfers(&self, cx: &mut Context<Self>) -> Vec<tokio::sync::oneshot::Receiver<()>> {
        self.tabs
            .iter()
            .flat_map(|session| session.update(cx, |s, cx| s.keep_transfers(cx)))
            .collect()
    }

    fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_quit(window, cx) {
            tracing::info!("quit from the keyboard");
            cx.quit();
        }
    }

    /// False when quitting would lose something: then the user is asked, and
    /// a yes quits.
    fn can_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let sessions = self.tabs.clone();
        if !self.settle_editors(
            &sessions,
            |this, window, cx| this.quit(window, cx),
            window,
            cx,
        ) {
            return false;
        }
        let programs = self
            .tabs
            .iter()
            .map(|session| session.read(cx).full_screen_count(cx))
            .sum();
        let mut losses = Vec::new();
        let (mut lost, mut lost_paused, mut kept) = (0, 0, 0);
        for session in &self.tabs {
            let session = session.read(cx);
            let (running, paused) = session.transfer_counts();
            let (kept_running, kept_paused) = session.transfers_kept_on_quit(cx);
            lost += running.saturating_sub(kept_running);
            lost_paused += paused.saturating_sub(kept_paused);
            kept += kept_running;
        }
        lost += self.files_view.read(cx).running_transfers();
        losses.extend(running_work_note(lost, programs, None, Closing::App));
        losses.extend(paused_note(lost_paused));
        losses.extend(kept_note(kept));
        for session in &self.tabs {
            let session = session.read(cx);
            losses.extend(unsent_note(
                session.unsent_edits(cx),
                session.conn_info.display_name(),
            ));
        }
        if self.servers_view.read(cx).has_unsaved_form(cx) || self.has_unsaved_settings(cx) {
            losses.push(tr("Unsaved changes in an open form will be lost.").to_string());
        }
        if losses.is_empty() {
            return true;
        }
        let question = Question {
            title: tr("Quit Flint?").into(),
            message: losses.join(" ").into(),
            preview: None,
            confirm_label: tr("Quit").into(),
            is_danger: true,
        };
        confirm_dialog::ask(question, window, cx, |_, cx| {
            tracing::info!("quit with work unfinished");
            cx.quit();
        });
        false
    }

    /// Close a tab the user asked to close, after a question when its
    /// transfers or full-screen programs would stop or edits were not uploaded.
    fn close_tab_asking(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.tabs.get(idx).cloned() else {
            return;
        };
        let weak = session.downgrade();
        let is_settled = self.settle_editors(
            std::slice::from_ref(&session),
            move |this, window, cx| {
                let idx = this.tabs.iter().position(|s| s.downgrade() == weak);
                if let Some(idx) = idx {
                    this.close_tab_asking(idx, window, cx);
                    this.refocus_front(window, cx);
                }
            },
            window,
            cx,
        );
        if !is_settled {
            return;
        }
        let losses = session_losses(session.read(cx), Closing::Tab, cx);
        if losses.is_empty() {
            self.close_tab_by_user(idx, cx);
            return;
        }
        let question = Question {
            title: tr("Close tab?").into(),
            message: losses.join(" ").into(),
            preview: None,
            confirm_label: tr("Close").into(),
            is_danger: true,
        };
        let session = session.downgrade();
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                let idx = this.tabs.iter().position(|s| s.downgrade() == session);
                if let Some(idx) = idx {
                    this.close_tab_by_user(idx, cx);
                    this.refocus_front(window, cx);
                }
            })
            .ok();
        });
    }

    /// True when no built-in editor of `sessions` has unsaved text. Otherwise
    /// the user is asked about the first one, and `then` runs once its text is
    /// on the host or dropped; it asks again about the next one.
    fn settle_editors(
        &mut self,
        sessions: &[Entity<ServerSession>],
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let unsaved = sessions
            .iter()
            .find_map(|s| Some((s.downgrade(), s.read(cx).unsaved_file(cx)?)));
        let Some((session, name)) = unsaved else {
            return true;
        };
        let then = Rc::new(then);
        let this = cx.weak_entity();
        confirm_dialog::ask_to_save(&name, window, cx, move |answer, window, cx| {
            let Some(session) = session.upgrade() else {
                return;
            };
            this.update(cx, |this, cx| match answer {
                UnsavedAnswer::Discard => {
                    session.update(cx, |session, cx| session.discard_editor(cx));
                    then(this, window, cx);
                }
                UnsavedAnswer::Save => this.save_editor_then(session, then.clone(), window, cx),
            })
            .ok();
        });
        false
    }

    /// Save the file in the editor of `session` and run `then` when the host
    /// has it. When it does not get there, the user is shown the editor.
    fn save_editor_then(
        &mut self,
        session: Entity<ServerSession>,
        then: Rc<impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !session.update(cx, |session, cx| session.save_editor(cx)) {
            self.show_session(&session, window, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let waits = this.update_in(cx, |this, window, cx| {
                match session.read(cx).is_editor_file_sent(cx) {
                    None => return true,
                    // Nobody can be asked behind the lock screen.
                    Some(_) if this.is_vault_locked(cx) => {}
                    Some(true) => then(this, window, cx),
                    Some(false) => this.show_session(&session, window, cx),
                }
                false
            });
            if !waits.unwrap_or(false) {
                break;
            }
        })
        .detach();
    }

    pub(crate) fn show_session(
        &mut self,
        session: &Entity<ServerSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(idx) = self.tabs.iter().position(|s| s == session) {
            self.set_active_tab(idx, window, cx);
        }
    }

    /// Unsaved text of the built-in editors goes to the cache when the app
    /// ends with nobody to ask.
    fn rescue_editors(&mut self, cx: &mut Context<Self>) {
        for session in self.tabs.clone() {
            session.update(cx, |session, cx| session.rescue_editor(cx));
        }
    }

    fn close_tab_by_user(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(session) = self.tabs.get(idx).map(|s| s.read(cx)) {
            if session.is_local {
                self.closed_tabs.push(None);
            } else if let Ok(id) = Uuid::parse_str(&session.server_id) {
                self.closed_tabs.push(Some(id));
            }
        }
        self.close_tab(idx, cx);
    }

    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_vault_locked(cx) {
            return;
        }
        while let Some(closed) = self.closed_tabs.pop() {
            let Some(id) = closed else {
                self.open_local_terminal(window, cx);
                return;
            };
            let exists = self
                .vault_state
                .read(cx)
                .manager()
                .is_some_and(|vm| vm.get_entry(id).is_ok());
            if exists && !hidden_hosts::is_hidden(id, cx) {
                self.open_server_by_id(id, window, cx);
                return;
            }
        }
    }

    fn close_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(session) = self.tabs.get(idx) {
            let server_id = session.read(cx).server_id.clone();
            self.grid
                .update(cx, |grid, cx| grid.drop_reconnecting(&server_id, cx));
        }
        self.remove_tab(idx, cx);
    }

    fn remove_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        let new_active = active_tab_after_close(self.active_tab, idx, self.tabs.len());
        let session = self.tabs.remove(idx);
        session.update(cx, |s, cx| s.cleanup_before_close(cx));
        self.set_front_tab(new_active, cx);
    }

    /// Ask what to do with the transfer the session's browser is holding back
    /// because its target name is taken. Does nothing when none is waiting.
    fn open_transfer_conflict_dialog(
        &mut self,
        session: Entity<ServerSession>,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = session.read(cx).browser.clone() else {
            return;
        };
        let Some(conflict) = browser.read(cx).pending_transfer_conflict().cloned() else {
            return;
        };
        let weak_browser = browser.downgrade();
        let wh = self.window_handle;
        cx.spawn(async move |_, cx| {
            cx.update_window(wh, |_, window, cx| {
                // Several conflicts announce themselves at once; the first
                // dialog asks about them one by one.
                if window.has_active_dialog(cx) {
                    return;
                }
                window.open_dialog(cx, move |dialog, _, cx| {
                    transfer_conflict_dialog(dialog, &conflict, &weak_browser, cx)
                });
            })
            .ok();
        })
        .detach();
    }

    fn open_conflict_dialog(&mut self, session: Entity<ServerSession>, cx: &mut Context<Self>) {
        let Some((local, reopened)) = session.read(cx).pending_conflict.front().cloned() else {
            return;
        };
        if let Some(reopened) = reopened {
            self.open_reopened_file_dialog(session.downgrade(), local, reopened, cx);
            return;
        }
        let browser = session.read(cx).browser.as_ref();
        // Then the other version is most likely the start of this one.
        let is_cut = browser.is_some_and(|b| b.read(cx).is_save_unfinished(&local));
        let weak_session = session.downgrade();
        let wh = self.window_handle;
        cx.spawn(async move |_, cx| {
            cx.update_window(wh, |_, window, cx| {
                let filename = local
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(tr("file"))
                    .to_string();
                let (title, message, overwrite_label) = conflict_texts(&filename, is_cut);
                window.open_dialog(cx, move |dialog, _, cx| {
                    let (lx, ws_x) = (local.clone(), weak_session.clone());
                    let (lc, ws_c) = (local.clone(), weak_session.clone());
                    let (lr, ws_r) = (local.clone(), weak_session.clone());
                    let (lo, ws_o) = (local.clone(), weak_session.clone());
                    dialog_chrome(dialog)
                        .w(scaled_px(DIALOG_WIDE, cx))
                        // Escape or a click outside: the same as Cancel.
                        .on_close(move |_, _, cx| {
                            answer_conflict(&ws_x, &lx, cx, |b, local, cx| {
                                b.resolve_conflict_cancel(&local, cx)
                            });
                        })
                        .child(
                            v_flex()
                                .gap(rems_from_px(10.))
                                .child(controls::dialog_title(title.clone()))
                                .child(
                                    div()
                                        .text_size(rems_from_px(13.))
                                        .text_color(crate::theme::text())
                                        .child(message.clone()),
                                )
                                .child(
                                    div().mt(rems_from_px(4.)).child(controls::dialog_footer(
                                        DialogAction::new().child(
                                            controls::quiet_button("conflict-cancel", tr("Cancel"))
                                                .on_click(move |_, window, cx| {
                                                    answer_conflict(
                                                        &ws_c,
                                                        &lc,
                                                        cx,
                                                        |b, local, cx| {
                                                            b.resolve_conflict_cancel(&local, cx)
                                                        },
                                                    );
                                                    window.close_dialog(cx);
                                                }),
                                        ),
                                        DialogAction::new().child(
                                            h_flex()
                                                .gap(rems_from_px(8.))
                                                .child(
                                                    controls::quiet_button(
                                                        "conflict-reload",
                                                        tr("Reload from host"),
                                                    )
                                                    .on_click(move |_, window, cx| {
                                                        answer_conflict(
                                                            &ws_r,
                                                            &lr,
                                                            cx,
                                                            |b, local, cx| {
                                                                b.resolve_conflict_reload(local, cx)
                                                            },
                                                        );
                                                        window.close_dialog(cx);
                                                    }),
                                                )
                                                .child(
                                                    controls::primary_button(
                                                        "conflict-overwrite",
                                                        overwrite_label,
                                                    )
                                                    .on_click(move |_, window, cx| {
                                                        answer_conflict(
                                                            &ws_o,
                                                            &lo,
                                                            cx,
                                                            |b, local, cx| {
                                                                b.resolve_conflict_overwrite(
                                                                    local, cx,
                                                                )
                                                            },
                                                        );
                                                        window.close_dialog(cx);
                                                    }),
                                                ),
                                        ),
                                    )),
                                ),
                        )
                });
            })
            .ok();
        })
        .detach();
    }

    /// The user opened a file whose copy on this computer may hold edits that
    /// never reached the host.
    fn open_reopened_file_dialog(
        &mut self,
        session: WeakEntity<ServerSession>,
        local: PathBuf,
        reopened: ReopenedFile,
        cx: &mut Context<Self>,
    ) {
        let filename = local
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let wh = self.window_handle;
        cx.spawn(async move |_, cx| {
            cx.update_window(wh, |_, window, cx| {
                window.open_dialog(cx, move |dialog, _, cx| {
                    let answer = {
                        let (session, local) = (session.clone(), local.clone());
                        move |cx: &mut App, action: ReopenAnswer| {
                            answer_conflict(&session, &local, cx, action)
                        }
                    };
                    let (on_escape, on_cancel) = (answer.clone(), answer.clone());
                    let (on_reload, on_keep) = (answer.clone(), answer);
                    let (reload_file, kept_file) = (reopened.clone(), reopened.clone());
                    let cancel = controls::quiet_button("reopen-cancel", tr("Cancel")).on_click(
                        move |_, window, cx| {
                            on_cancel(cx, Box::new(|_, _, _| {}));
                            window.close_dialog(cx);
                        },
                    );
                    let reload = controls::quiet_button("reopen-reload", tr("Reload from host"))
                        .on_click(move |_, window, cx| {
                            let file = reload_file.clone();
                            on_reload(
                                cx,
                                Box::new(|b, local, cx| b.reload_reopened(local, file, cx)),
                            );
                            window.close_dialog(cx);
                        });
                    let keep = controls::primary_button("reopen-keep", tr("Open my copy")).on_click(
                        move |_, window, cx| {
                            let file = kept_file.clone();
                            on_keep(cx, Box::new(|b, local, cx| b.open_my_copy(local, file, cx)));
                            window.close_dialog(cx);
                        },
                    );
                    dialog_chrome(dialog)
                        .w(scaled_px(DIALOG_WIDE, cx))
                        // Escape or a click outside: the same as Cancel.
                        .on_close(move |_, _, cx| on_escape(cx, Box::new(|_, _, _| {})))
                        .child(
                            v_flex()
                                .gap(rems_from_px(10.))
                                .child(controls::dialog_title(trf!(
                                    "{filename} differs from the host",
                                    filename = filename
                                )))
                                .child(
                                    div()
                                        .text_size(rems_from_px(13.))
                                        .text_color(crate::theme::text())
                                        .child(
                                            tr("This computer has a copy with changes that may not have been uploaded."),
                                        ),
                                )
                                .child(div().mt(rems_from_px(4.)).child(controls::dialog_footer(
                                    cancel,
                                    h_flex().gap(rems_from_px(8.)).child(reload).child(keep),
                                ))),
                        )
                });
            })
            .ok();
        })
        .detach();
    }

    fn show_picker_for(&mut self, extension: String, local: PathBuf, cx: &mut Context<Self>) {
        let file_associations = self.file_associations.clone();
        let picker = cx.new(|cx| AppPicker::new(extension, local, file_associations, cx));
        cx.subscribe(&picker, |this, _, event: &AppPickerEvent, cx| {
            if let AppPickerEvent::OpenFailed(message) = event {
                this.set_error(message.clone(), cx);
            }
            let wh = this.window_handle;
            cx.spawn(async move |_, cx| {
                cx.update_window(wh, |_, window, cx| {
                    window.close_dialog(cx);
                })
                .ok();
            })
            .detach();
        })
        .detach();
        let wh = self.window_handle;
        cx.spawn(async move |_, cx| {
            cx.update_window(wh, |_, window, cx| {
                window.open_dialog(cx, move |dialog, _, cx| {
                    dialog_chrome(dialog)
                        .w(scaled_px(DIALOG_WIDE, cx))
                        .child(picker.clone())
                });
            })
            .ok();
        })
        .detach();
    }

    /// Return every left file pane that shows this host to this computer.
    fn drop_peer_for(&mut self, entry_id: &str, cx: &mut Context<Self>) {
        for session in &self.tabs {
            session.update(cx, |session, cx| session.drop_peer_for(entry_id, cx));
        }
        self.files_view
            .update(cx, |files, cx| files.drop_host(entry_id, cx));
    }

    /// Delete the hosts, after a question when their open tabs would lose work.
    fn delete_hosts(&mut self, ids: Vec<Uuid>, window: &mut Window, cx: &mut Context<Self>) {
        let hosts: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let closing = match ids.len() {
            1 => Closing::Host,
            _ => Closing::Hosts,
        };
        let mut losses = Vec::new();
        for session in &self.tabs {
            let session = session.read(cx);
            if hosts.contains(&session.server_id) {
                losses.extend(session_losses(session, closing, cx));
                continue;
            }
            // The host may also be the left server of another tab.
            let is_left_server = session
                .peer
                .as_ref()
                .is_some_and(|peer| hosts.contains(&peer.info.id));
            let browser = session.browser.as_ref().filter(|_| is_left_server);
            let transfers = browser.map_or(0, |browser| browser.read(cx).left_transfers());
            let place = session.conn_info.display_name();
            losses.extend(running_work_note(transfers, 0, Some(place), closing));
        }
        let transfers = self.files_view.read(cx).running_transfers_with(&hosts);
        losses.extend(running_work_note(transfers, 0, Some("SFTP"), closing));
        if losses.is_empty() {
            self.hide_deleted_hosts(ids, window, cx);
            return;
        }
        let question = Question {
            title: match ids.len() {
                1 => tr("Delete host?").into(),
                _ => tr("Delete hosts?").into(),
            },
            message: losses.join(" ").into(),
            preview: None,
            confirm_label: tr("Delete").into(),
            is_danger: true,
        };
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                this.hide_deleted_hosts(ids.clone(), window, cx)
            })
            .ok();
        });
    }

    /// Hide the hosts at once and delete them when the "Undo" toast goes.
    /// Their tabs stay open until then.
    fn hide_deleted_hosts(&mut self, ids: Vec<Uuid>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        let names: Vec<String> = ids
            .iter()
            .filter_map(|id| vault.get_entry(*id).ok())
            .map(|e| if e.label.is_empty() { e.host } else { e.label })
            .collect();
        if names.is_empty() {
            return;
        }
        // Deleting a bastion drops the jump-host link of every host behind it.
        let behind: Vec<String> = ids
            .iter()
            .flat_map(|id| vault.servers_using_jump_host(*id))
            .filter(|name| !names.contains(name))
            .collect();
        let mut message = match names.as_slice() {
            [name] => trf!("Deleted \u{201C}{name}\u{201D}", name = name),
            _ => trn!(names.len(), "Deleted {count} host", "Deleted {count} hosts"),
        };
        let kept = match names.len() {
            1 => tr(crate::ui::settings::KEPT_NOTE),
            _ => tr("They stay in Settings, Recently deleted for 30 days."),
        };
        message.push_str(&format!(". {kept}"));
        if !behind.is_empty() {
            let direct = trf!("{hosts} will connect directly", hosts = behind.join(", "));
            message.push_str(&format!(" {direct}"));
        }
        hidden_hosts::hide(&ids, cx);
        self.sync_session_states(cx);
        self.vault_state.update(cx, |_, cx| cx.notify());
        tracing::info!(count = ids.len(), "hosts hidden until the undo toast goes");

        let toast_key = ids.first().map(|id| id.to_string()).unwrap_or_default();
        let (undo_ids, close_ids) = (ids.clone(), ids);
        let (undo_this, close_this) = (cx.weak_entity(), cx.weak_entity());
        let toast = Notification::new()
            .message(message)
            .id1::<HostDeleteToast>(gpui::SharedString::from(toast_key))
            .action(move |_, _, _| {
                let (ids, this) = (undo_ids.clone(), undo_this.clone());
                Button::new("undo-delete")
                    .small()
                    .h(rems_from_px(24.))
                    .ghost()
                    .child(tr("Undo"))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.undo_delete_hosts(&ids, cx))
                            .ok();
                    })
            })
            .autohide(true)
            .on_close(move |window, cx| {
                let unsent = close_this
                    .update(cx, |this, cx| this.delete_hidden_hosts(&close_ids, cx))
                    .unwrap_or_default();
                // The list of toasts is busy closing this one.
                window.defer(cx, move |window, cx| {
                    for files in unsent {
                        show_unsent_toast(files, window, cx);
                    }
                });
            });
        window.push_notification(toast, cx);
    }

    /// One more terminal on the host: in its tab when it is open, else the
    /// first one of a new tab.
    fn connect_in_new_tab(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.tab_index_for_host(&id.to_string(), cx) else {
            self.open_server_by_id(id, window, cx);
            return;
        };
        self.set_active_tab(idx, window, cx);
        if let Some(session) = self.tabs.get(idx) {
            session.update(cx, |session, cx| session.open_extra_terminal(cx));
        }
    }

    /// The host in a tab of its own, with its files shown and holding the keys.
    fn open_files(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_files_for_server = Some(id);
        self.open_server_by_id(id, window, cx);
        self.show_pending_files(cx);
    }

    fn show_pending_files(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.pending_files_for_server else {
            return;
        };
        let Some(idx) = self.tab_index_for_host(&id.to_string(), cx) else {
            return;
        };
        self.pending_files_for_server = None;
        self.tabs[idx].update(cx, |session, cx| session.show_files(cx));
    }

    /// The host's files in the left pane of the session in front, beside
    /// its own. With no server session in front it just opens.
    fn open_in_split(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let front = self
            .session_on_screen()
            .filter(|session| !session.read(cx).is_local)
            .cloned();
        match front {
            Some(session) => {
                self.focus_handle.focus(window, cx);
                self.open_peer(&session.downgrade(), Some(id), window, cx);
            }
            None => self.open_server_by_id(id, window, cx),
        }
    }

    fn change_labels(
        &mut self,
        hosts: &[Uuid],
        change: &LabelChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            LabelChange::Group(group) => self.move_hosts_to_group(hosts, *group, cx),
            LabelChange::NewGroup => self.ask_new_group(hosts.to_vec(), window, cx),
            LabelChange::Tag(tag) => self.add_tag_to_hosts(hosts, tag, cx),
            LabelChange::NewTag => self.ask_new_tag(hosts.to_vec(), window, cx),
        }
    }

    fn move_hosts_to_group(&mut self, hosts: &[Uuid], group: Option<Uuid>, cx: &mut Context<Self>) {
        let result = self.edit_vault(cx, |vault| host_labels::move_to_group(vault, hosts, group));
        if let Err(e) = result {
            self.set_error(
                trf!("Could not move the hosts: {error}", error = tr_error(&e)),
                cx,
            );
        }
    }

    fn add_tag_to_hosts(&mut self, hosts: &[Uuid], tag: &str, cx: &mut Context<Self>) {
        let result = self.edit_vault(cx, |vault| host_labels::add_tag(vault, hosts, tag));
        if let Err(e) = result {
            self.set_error(
                trf!("Could not add the tag: {error}", error = tr_error(&e)),
                cx,
            );
        }
    }

    /// A change to the groups or tags in the vault. The error is logged here.
    fn edit_vault(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut VaultManager) -> Result<(), VaultError>,
    ) -> Result<(), String> {
        self.vault_state
            .update(cx, |vault_state, cx| {
                let result = vault_state.manager_mut().map(edit);
                cx.notify();
                result
            })
            .ok_or("the vault is locked")?
            .inspect_err(|e| tracing::error!(%e, "failed to change groups or tags"))
            .map_err(|e| e.to_string())
    }

    fn ask_new_group(&mut self, hosts: Vec<Uuid>, window: &mut Window, cx: &mut Context<Self>) {
        let request = NameRequest {
            title: tr("New group"),
            initial: String::new(),
            placeholder: tr("Type a name, a/b nests"),
            confirm_label: tr("Move"),
        };
        let this = cx.entity();
        name_dialog::ask(request, window, cx, move |path, _, cx| {
            this.update(cx, |this, cx| {
                this.edit_vault(cx, |vault| {
                    host_labels::move_to_new_group(vault, &hosts, path)
                })
                .map_err(|e| trf!("Could not move the hosts: {error}", error = tr_error(&e)))?;
                this.servers_view
                    .update(cx, |view, cx| view.deselect(&hosts, cx));
                Ok(())
            })
        });
    }

    fn ask_new_tag(&mut self, hosts: Vec<Uuid>, window: &mut Window, cx: &mut Context<Self>) {
        let request = NameRequest {
            title: tr("New tag"),
            initial: String::new(),
            placeholder: tr("Tag name"),
            confirm_label: tr("Add"),
        };
        let this = cx.entity();
        name_dialog::ask(request, window, cx, move |tag, _, cx| {
            this.update(cx, |this, cx| {
                this.edit_vault(cx, |vault| host_labels::add_tag(vault, &hosts, tag))
                    .map_err(|e| trf!("Could not add the tag: {error}", error = tr_error(&e)))?;
                this.servers_view
                    .update(cx, |view, cx| view.deselect(&hosts, cx));
                Ok(())
            })
        });
    }

    fn ask_group_name(&mut self, group: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let vault_state = self.vault_state.read(cx);
        let Some(name) = vault_state.manager().and_then(|vm| vm.group_name(group)) else {
            return;
        };
        let request = NameRequest {
            title: tr("Rename group"),
            initial: name,
            placeholder: tr("Group name"),
            confirm_label: tr("Save"),
        };
        let this = cx.entity();
        name_dialog::ask(request, window, cx, move |name, _, cx| {
            this.update(cx, |this, cx| {
                this.rename_group(group, name, cx)
                    .map_err(|e| trf!("Could not rename the group: {error}", error = tr_error(&e)))
            })
        });
    }

    /// A list filtered by the group, or by one inside it, stays filtered.
    fn rename_group(
        &mut self,
        group: Uuid,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let group_paths = |this: &Self, cx: &App| {
            let vault = this.vault_state.read(cx).manager();
            vault.map(|vm| vm.list_group_paths()).unwrap_or_default()
        };
        let paths_before = group_paths(self, cx);
        self.edit_vault(cx, |vault| vault.rename_group(group, name))?;
        let HostScope::Group(shown) = self.servers_view.read(cx).scope().clone() else {
            return Ok(());
        };
        let shown_id = paths_before.iter().find(|(_, path)| *path == shown);
        let renamed = group_paths(self, cx)
            .into_iter()
            .find(|(id, _)| shown_id.is_some_and(|(shown_id, _)| shown_id == id));
        if let Some((_, path)) = renamed {
            let scope = HostScope::Group(path);
            self.sidebar
                .update(cx, |sidebar, cx| sidebar.set_scope(scope.clone(), cx));
            self.servers_view
                .update(cx, |view, cx| view.set_scope(scope, cx));
        }
        Ok(())
    }

    fn undo_delete_hosts(&mut self, ids: &[Uuid], cx: &mut Context<Self>) {
        let restored = hidden_hosts::unhide(ids, cx);
        tracing::info!(count = restored.len(), "host delete undone");
        self.sync_session_states(cx);
        self.vault_state.update(cx, |_, cx| cx.notify());
        // The toast closes after the click and must find nothing left to delete.
        if let Some(window) = cx.active_window() {
            let key = ids.first().map(|id| id.to_string()).unwrap_or_default();
            cx.defer(move |cx| {
                window
                    .update(cx, |_, window, cx| {
                        window.remove_notification1::<HostDeleteToast>(
                            gpui::SharedString::from(key),
                            cx,
                        )
                    })
                    .ok();
            });
        }
    }

    /// Delete those of `ids` that are still hidden. Called when the toast
    /// goes, on lock and on quit. Returns the edited files that only this
    /// computer has now.
    fn delete_hidden_hosts(&mut self, ids: &[Uuid], cx: &mut Context<Self>) -> Vec<UnsentFiles> {
        let ids = hidden_hosts::unhide(ids, cx);
        let mut unsent = Vec::new();
        if ids.is_empty() {
            return unsent;
        }
        let result = self.vault_state.update(cx, |vs, cx| {
            let result = vs.manager_mut().map(|vm| {
                vm.batch(|vm| {
                    ids.iter()
                        // An open tab follows its host to a new id, see `follow_renamed_hosts`.
                        .map(|id| (*id, vm.current_id(*id), vm.delete_entry(*id)))
                        .collect::<Vec<_>>()
                })
            });
            cx.notify();
            result
        });
        let mut errors = Vec::new();
        match result {
            Some(Ok(results)) => {
                for (id, current_id, result) in results {
                    match result {
                        Ok(()) => unsent.extend(self.close_deleted_host(id, current_id, cx)),
                        Err(e) => errors.push(e.to_string()),
                    }
                }
            }
            Some(Err(e)) => errors.push(e.to_string()),
            None => errors.push("the vault is locked".to_string()),
        }
        // A host that could not be deleted is listed again.
        self.sync_session_states(cx);
        for id in &ids {
            Preferences::forget_host(*id, cx);
        }
        if let Some(e) = errors.first() {
            tracing::error!(%e, "failed to delete hosts");
            self.set_error(
                trf!("Could not delete the host: {error}", error = tr_error(e)),
                cx,
            );
            return unsent;
        }
        tracing::info!(count = ids.len(), "hosts deleted");
        unsent
    }

    fn close_deleted_host(
        &mut self,
        id: Uuid,
        current_id: Uuid,
        cx: &mut Context<Self>,
    ) -> Option<UnsentFiles> {
        self.drop_peer_for(&id.to_string(), cx);
        self.closed_tabs.forget(id);
        self.closed_tabs.forget(current_id);
        let idx = self.tab_index_for_host(&current_id.to_string(), cx)?;
        let session = self.tabs.get(idx)?.clone();
        session.update(cx, |session, cx| session.rescue_editor(cx));
        // Closing the tab forgets which files were open.
        let unsent = session.read(cx).unsent_files(cx);
        self.close_tab(idx, cx);
        unsent
    }

    /// Opens the import dialog by itself for a vault just made, if this
    /// computer has hosts to import.
    pub fn offer_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async { crate::import::scan_all().len() })
                .await;
            this.update_in(cx, |this, window, cx| {
                let manager = this.vault_state.read(cx).manager();
                let is_empty = manager
                    .and_then(|manager| manager.list_entries().ok())
                    .is_some_and(|hosts| hosts.is_empty());
                if found > 0 && is_empty && !this.is_overlay_open(window, cx) {
                    this.show_import_dialog(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Dialog for importing hosts from ~/.ssh/config and PuTTY sessions.
    fn show_import_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ImportView> {
        let view = cx.new(|cx| ImportView::new(self.vault_state.clone(), window, cx));

        cx.subscribe_in(
            &view,
            window,
            |this, _view, event, window, cx| match event {
                ImportViewEvent::Done(counts) => {
                    window.close_dialog(cx);
                    match counts.message() {
                        (message, true) => this.set_error(message, cx),
                        (message, false) => this.set_status(message, cx),
                    }
                }
                ImportViewEvent::Cancelled => {
                    window.close_dialog(cx);
                }
            },
        )
        .detach();

        let view_for_dialog = view.clone();
        window.open_dialog(&mut *cx, move |dialog, _, cx| {
            dialog_chrome(dialog)
                .w(scaled_px(DIALOG_WIDE, cx))
                .child(view_for_dialog.clone())
        });
        view
    }

    /// The import dialog, already reading the Termius installed here.
    fn show_termius_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Preferences::update(cx, |prefs| prefs.is_termius_offer_retired = true);
        #[cfg_attr(not(windows), allow(unused_variables))]
        let view = self.show_import_dialog(window, cx);
        #[cfg(windows)]
        view.update(cx, |view, cx| view.pick_installed_termius(window, cx));
    }

    /// Clone a server into a new entry (fresh id, "<label> copy"), so the user
    /// can tweak it without retyping. The ServersView observer refreshes the grid.
    fn duplicate_server(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let entry = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| Some((vm.get_entry(id).ok()?, vm.is_team_record(id))));
        let Some((entry, is_team)) = entry else {
            return;
        };

        let mut copy = entry.clone();
        copy.id = Uuid::new_v4();
        // The copy is personal, where these options would run on this computer.
        if is_team {
            copy.drop_team_options();
        }
        // A host without a name is shown by its address, so its copy is too.
        let name = if entry.label.is_empty() {
            &entry.host
        } else {
            &entry.label
        };
        copy.label = format!("{name} copy");
        // A clone is a distinct host record: it has never connected, so drop
        // session-derived state that belongs to the original.
        copy.last_opened_at = None;
        copy.host_key_fingerprint = None;
        copy.os = None;
        copy.last_local_dir = None;
        copy.last_remote_dir = None;
        // Forwards come along, but a forward id addresses one vault row's rule;
        // two hosts must never carry the same one.
        for forward in copy.forwards.iter_mut() {
            forward.id = Uuid::new_v4();
        }

        let result = self.vault_state.update(cx, |vs, cx| {
            let r = vs.manager_mut().map(|vm| vm.add_entry(copy));
            cx.notify();
            r
        });
        if let Some(Err(e)) = result {
            tracing::error!(?e, "failed to duplicate server");
        }
    }

    fn sessions_of(&self, id: Uuid, cx: &App) -> Vec<Entity<ServerSession>> {
        let target = id.to_string();
        self.tabs
            .iter()
            .filter(|session| session.read(cx).server_id == target)
            .cloned()
            .collect()
    }

    /// Hand a host's just-saved forwards to its open session, if it has one.
    fn push_edits_to_session(
        &mut self,
        id: Uuid,
        forwards: Vec<ForwardRuntime>,
        is_tmux: bool,
        cx: &mut Context<Self>,
    ) {
        for session in self.sessions_of(id, cx) {
            let forwards = forwards.clone();
            session.update(cx, |session, cx| {
                // For the terminals opened from now on.
                session.tmux.is_on = is_tmux;
                session.update_forwards(forwards, cx);
            });
        }
    }

    /// A shared host is about to be saved with a key its team does not hold
    /// yet. Saving shares the key with every member, so the first Save only
    /// says so in the form; a second Save with the same key goes through.
    /// Returns whether the save has to wait.
    fn asks_before_sharing_key(
        &mut self,
        entry: &ServerEntry,
        form: &Entity<ServerFormView>,
        cx: &mut Context<Self>,
    ) -> bool {
        let shared = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vault| vault.key_shared_by_saving(entry));
        let Some((key_name, team)) = shared else {
            return false;
        };
        let crate::vault::AuthMethod::PrivateKey { key_id } = entry.auth else {
            return false;
        };
        if self.key_share_asked == Some((entry.id, key_id)) {
            return false;
        }
        self.key_share_asked = Some((entry.id, key_id));
        let message = trf!(
            "This host is shared with {team}. Saving also shares the key \"{key_name}\" there: \
             every member who sees the host will be able to use it. Press Save again to confirm.",
            team = team,
            key_name = key_name
        );
        form.update(cx, |form, cx| form.set_warning(message, cx));
        true
    }

    /// The dialog behind the title bar's chip.
    fn open_update_mark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let service = UpdateService::global(cx);
        match service.read(cx).unskipped_release(cx) {
            Some(_) => self.show_update_dialog(window, cx),
            None => self.show_whats_new_dialog(window, cx),
        }
    }

    /// Everything since the update of this run the first time, then this version's notes.
    fn show_whats_new_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let updated_from = UpdateService::global(cx).update(cx, |service, cx| {
            cx.notify();
            service.updated_from.take()
        });
        let view = cx.new(|cx| WhatsNewView::new(updated_from, window, cx));
        cx.subscribe_in(
            &view,
            window,
            |_, _, event: &WhatsNewEvent, window, cx| match event {
                // close_dialog puts focus back where it was, often a terminal
                WhatsNewEvent::Closed => window.close_dialog(cx),
            },
        )
        .detach();
        window.open_dialog(&mut *cx, move |dialog, _, cx| {
            // The picture and the footer's line reach the edges, so the view has the padding.
            dialog_chrome(dialog)
                .bg(crate::theme::modal_surface())
                .p_0()
                .close_button(false)
                .w(scaled_px(view.read(cx).width(), cx))
                .child(view.clone())
        });
    }

    /// The dialog with the newer build's notes and its download.
    fn show_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open_sessions = self.tabs.len();
        let view = cx.new(|cx| UpdateView::new(open_sessions, window, cx));
        cx.subscribe_in(
            &view,
            window,
            |this, _, event: &UpdateViewEvent, window, cx| match event {
                UpdateViewEvent::Closed => {
                    window.close_dialog(cx);
                    this.focus_handle.focus(window, cx);
                }
            },
        )
        .detach();
        window.open_dialog(&mut *cx, move |dialog, _, cx| {
            dialog_chrome(dialog)
                .bg(crate::theme::modal_surface())
                .p_0()
                .close_button(false)
                .w(scaled_px(UpdateView::width(cx), cx))
                .child(view.clone())
        });
    }

    /// The dialog for writing to the developer.
    fn show_feedback_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| FeedbackView::new(self.vault_state.clone(), window, cx));
        cx.subscribe_in(
            &view,
            window,
            |this, _, event: &FeedbackEvent, window, cx| match event {
                FeedbackEvent::Closed => {
                    window.close_dialog(cx);
                    this.focus_handle.focus(window, cx);
                }
                FeedbackEvent::SignInRequested => {
                    window.close_dialog(cx);
                    this.open_settings_section(SettingsSection::Sync, window, cx);
                }
            },
        )
        .detach();
        window.open_dialog(&mut *cx, move |dialog, _, cx| {
            dialog_chrome(dialog)
                .w(scaled_px(DIALOG_WIDE, cx))
                .child(view.clone())
        });
    }

    /// Run `action`, which drops the open host form, after a question when
    /// that form has unsaved changes.
    fn leave_form_for(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let has_changes = self.servers_view.read(cx).has_unsaved_form(cx);
        confirm_dialog::ask_to_discard(
            self,
            has_changes,
            tr("The host form has changes that are not saved. They will be lost."),
            window,
            cx,
            action,
        );
    }

    fn show_edit_form(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_form_for(window, cx, move |this, window, cx| {
            this.open_edit_form(id, window, cx)
        });
    }

    fn open_edit_form(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_entry(id).ok());
        let Some(entry) = entry else { return };
        let mode = FormMode::Edit {
            id: entry.id,
            created_at: entry.created_at,
        };
        self.show_server_form_with_entry(mode, Some(entry), window, cx);
    }

    fn show_server_form(&mut self, mode: FormMode, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_form_for(window, cx, move |this, window, cx| {
            this.show_server_form_with_entry(mode, None, window, cx)
        });
    }

    fn show_server_form_with_entry(
        &mut self,
        mode: FormMode,
        prefill: Option<ServerEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_add = matches!(mode, FormMode::Add);
        let form =
            cx.new(|cx| ServerFormView::new(mode, prefill, self.vault_state.clone(), window, cx));

        cx.subscribe_in(&form, window, move |this, form, event, window, cx| {
            match event {
                FormEvent::Saved {
                    entry,
                    should_connect,
                } => {
                    let id = entry.id;
                    if !is_add && this.asks_before_sharing_key(entry, form, cx) {
                        return;
                    }
                    let result = this.vault_state.update(cx, |vs, cx| {
                        cx.notify();
                        vs.manager_mut().map(|vm| {
                            if is_add {
                                vm.add_entry(entry.clone())
                            } else {
                                let mut entry = entry.clone();
                                if let Ok(stored) = vm.get_entry(id) {
                                    keep_stored_fields(&mut entry, stored, vm.is_team_record(id));
                                }
                                vm.update_entry(entry)
                            }
                        })
                    });
                    if let Some(Err(e)) = result {
                        // A rejected jump-host link lands here; the form stays
                        // open, so the reason has to be shown in it.
                        tracing::error!(?e, "failed to save vault entry");
                        let message = tr_error(&e);
                        form.update(cx, |form, cx| form.set_error(message, cx));
                        return;
                    }
                    // The form owns forwards, so a live session must not keep
                    // running rules the user just changed or deleted.
                    if !is_add {
                        let is_team_host = this
                            .vault_state
                            .read(cx)
                            .manager()
                            .is_some_and(|vm| vm.is_team_record(id));
                        let forwards = forward_runtimes(entry, is_team_host);
                        this.push_edits_to_session(id, forwards, entry.is_tmux, cx);
                        let has_x11 = entry.forward_x11 && !is_team_host;
                        let display = has_x11.then(LocalDisplay::from_env);
                        for session in this.sessions_of(id, cx) {
                            session.update(cx, |s, cx| s.set_x11(display.clone(), cx));
                        }
                        // Also in the sessions that go through this host.
                        let encoding = find_encoding(entry.text_encoding.as_deref());
                        for session in &this.tabs {
                            session.read(cx).set_old_server_options(
                                &id.to_string(),
                                entry.is_legacy,
                                encoding,
                            );
                        }
                    }
                    this.key_share_asked = None;
                    this.close_server_form(window, cx);
                    if !is_add {
                        this.reconnect_failed_sessions(id, window, cx);
                    }
                    if *should_connect {
                        this.open_server_by_id(id, window, cx);
                    } else if is_add {
                        this.servers_view
                            .update(cx, |view, cx| view.select_host(id, window, cx));
                    }
                }
                FormEvent::Cancelled => this.leave_form_for(window, cx, |this, window, cx| {
                    this.key_share_asked = None;
                    this.close_server_form(window, cx);
                }),
                // The form stays open, so the user's edits survive.
                FormEvent::ExportKeyToHost { host, key } => {
                    this.add_key_to_host(*host, *key, window, cx)
                }
            }
        })
        .detach();

        // The form opens in the hosts screen's right pane, beside the list.
        // The hosts screen is now in front; marking it as focused keeps
        // `focus_front_tab_if_changed` from moving the keys to the list.
        self.key_share_asked = None;
        self.show_all_servers(cx);
        self.focused_tab = None;
        self.servers_view
            .update(cx, |view, cx| view.show_form(form.clone(), cx));
        // A host starts from its address; pasting `user@host:port` there
        // fills the user and the port too.
        form.update(cx, |form, cx| form.focus_host(window, cx));
    }

    fn close_server_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.servers_view.update(cx, |view, cx| view.close_form(cx));
        if self.active_tab >= self.tabs.len() {
            self.servers_view.focus_handle(cx).focus(window, cx);
        }
    }

    /// Settings fill the main area, or the palette or a dialog sits on top
    /// of it: session shortcuts would act on something out of sight.
    fn is_overlay_open(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.settings_view.is_some()
            || self.command_palette.is_some()
            || window.has_active_dialog(cx)
    }

    /// gpui shows the tooltip of a button that a dialog has covered, until the mouse moves.
    fn drop_covered_tooltip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_open = self.command_palette.is_some() || window.has_active_dialog(cx);
        let had_overlay = std::mem::replace(&mut self.had_overlay, is_open);
        if !is_open || had_overlay || window.last_input_was_keyboard() {
            return;
        }
        window.defer(cx, |window, cx| {
            let event = MouseMoveEvent {
                position: window.mouse_position(),
                pressed_button: None,
                modifiers: window.modifiers(),
            };
            window.dispatch_event(PlatformInput::MouseMove(event), cx);
        });
    }

    fn shortcut_close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        // In the grid it takes away the tile, never a whole session.
        if self.is_grid_shown {
            self.grid.update(cx, |grid, cx| grid.close_active_tile(cx));
            return;
        }
        if self.is_files_shown {
            self.files_view
                .update(cx, |files, cx| files.close_active_pane(cx));
            return;
        }
        let idx = self.active_tab;
        self.close_tab_asking(idx, window, cx);
    }

    fn shortcut_toggle_files_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        let Some(session) = self.session_on_screen() else {
            return;
        };
        session.update(cx, |session, cx| session.toggle_files_focus(window, cx));
    }

    fn shortcut_new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        // With no tab in front there is no session to add a shell to.
        if self.tabs.get(self.active_tab).is_none() {
            self.open_local_terminal(window, cx);
            return;
        }
        self.open_extra_terminal(cx);
    }

    /// The session drawn now: none while the grid or the host list is.
    fn session_on_screen(&self) -> Option<&Entity<ServerSession>> {
        self.tabs
            .get(self.active_tab)
            .filter(|_| !self.is_grid_shown)
    }

    /// A shortcut for the terminals of the tab in front.
    fn shortcut_in_session(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut ServerSession, &mut Window, &mut Context<ServerSession>),
    ) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        if let Some(session) = self.session_on_screen().cloned() {
            session.update(cx, |session, cx| run(session, window, cx));
        }
    }

    fn shortcut_toggle_sftp_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        self.toggle_sftp_pane(cx);
    }

    /// One more shell in the active session, over the connection it has.
    fn open_extra_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.tabs.get(self.active_tab) else {
            return;
        };
        if self.is_grid_shown && self.grid.read(cx).is_full() {
            self.set_error(tr("The grid is full. Remove a terminal first.").into(), cx);
            return;
        }
        session.update(cx, |session, cx| session.open_extra_terminal(cx));
    }

    /// A shell on this computer beside the server's in the tab in front, or
    /// a local tab of its own when no tab is open.
    fn open_local_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_grid_shown {
            return;
        }
        let Some(session) = self.tabs.get(self.active_tab) else {
            self.open_local_terminal(window, cx);
            return;
        };
        session.update(cx, |session, cx| session.open_local_beside(cx));
    }

    fn split_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session_on_screen() else {
            return;
        };
        session.update(cx, |session, cx| session.split_terminal(cx));
    }

    fn join_terminals(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session_on_screen() else {
            return;
        };
        session.update(cx, |session, cx| session.join_terminals(cx));
    }

    fn toggle_sftp_pane(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session_on_screen() else {
            return;
        };
        session.update(cx, |session, cx| session.toggle_sftp_pane(cx));
    }

    fn shortcut_toggle_server_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        self.toggle_server_panel(cx);
    }

    fn toggle_server_panel(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session_on_screen() else {
            return;
        };
        session.update(cx, |session, cx| session.toggle_server_panel(cx));
    }

    fn shortcut_toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        self.toggle_sidebar(cx);
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        // With the tabs on top the sidebar is beside the hosts only.
        let is_beside_hosts =
            self.active_tab >= self.tabs.len() && !self.is_grid_shown && !self.is_files_shown;
        if Preferences::is_tabs_on_top(cx) && !is_beside_hosts {
            Preferences::update(cx, |prefs| prefs.is_sidebar_shown = true);
            self.show_all_servers(cx);
            return;
        }
        let is_shown = !Preferences::is_sidebar_shown(cx);
        Preferences::update(cx, |prefs| prefs.is_sidebar_shown = is_shown);
        cx.notify();
    }

    fn shortcut_next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        self.step_tab(next_tab_index, window, cx);
    }

    fn shortcut_prev_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        self.step_tab(prev_tab_index, window, cx);
    }

    /// The grid's tab stands after the sessions.
    fn step_tab(
        &mut self,
        step: fn(usize, usize) -> Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order = self.tab_order(cx);
        let has_grid = self.is_grid_tab_shown(cx);
        let count = order.len() + usize::from(has_grid);
        let current = match has_grid {
            true if self.is_grid_shown => order.len(),
            true if self.session_on_screen().is_none() => count,
            _ => position_in(&order, self.active_tab),
        };
        match step(current, count).map(|ix| order.get(ix)) {
            Some(Some(&tab)) => self.set_active_tab(tab, window, cx),
            Some(None) if !self.is_grid_shown => self.toggle_grid(window, cx),
            _ => {}
        }
    }

    fn shortcut_activate_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        if let Some(&tab) = self.tab_order(cx).get(idx) {
            self.set_active_tab(tab, window, cx);
        }
    }

    /// The tabs as the sidebar lists them, top to bottom, or in the order they
    /// were opened when they are along the top. The tab of a host just deleted
    /// is not among them.
    fn tab_order(&self, cx: &App) -> Vec<usize> {
        let ids: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| tab.read(cx).server_id.clone())
            .collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let pinned = match Preferences::is_tabs_on_top(cx) {
            true => Vec::new(),
            false => Preferences::pinned_hosts(cx),
        };
        let mut order = crate::ui::sidebar::tab_order(&ids, &pinned);
        order.retain(|ix| !is_host_hidden(ids[*ix], cx));
        order
    }

    /// The top of the sidebar: room for the traffic lights, the sidebar
    /// button, and the rest of the strip moves the window.
    fn render_sidebar_title_row(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .flex_none()
            .w_full()
            .h(window_chrome::TITLE_BAR_HEIGHT)
            .items_center()
            .child(window_chrome::title_leading(
                window,
                cx,
                Box::new(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
                None,
            ))
            .child(window_chrome::drag_region("sidebar-title-drag"))
    }

    /// The title row above a tab or Settings: the header of a connected session,
    /// else a bare strip that moves the window. `width` is the room it has.
    fn render_title_row(
        &self,
        is_sidebar_shown: bool,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_tabs_on_top = Preferences::is_tabs_on_top(cx);
        let has_leading = !is_sidebar_shown && !is_tabs_on_top;
        let leading = has_leading.then(|| {
            window_chrome::title_leading(
                window,
                cx,
                Box::new(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
                Some(Box::new(cx.listener(|this, _, window, cx| {
                    this.toggle_command_palette(window, cx)
                }))),
            )
        });
        let update_mark = window_chrome::update_mark(
            cx,
            Box::new(cx.listener(|this, _, window, cx| this.open_update_mark(window, cx))),
        )
        .filter(|_| !is_tabs_on_top);
        let window_controls = window_chrome::row_controls(window, cx);
        let taken = window_chrome::taken_width(
            has_leading,
            update_mark.is_some(),
            window_controls.is_some(),
        );
        let room = width - taken;
        let is_tab_shown = self.settings_view.is_none() && !self.is_grid_shown;
        let files_header = (is_tab_shown && self.is_files_shown).then(|| {
            self.files_view
                .update(cx, |files, cx| files.render_header(cx))
        });
        let header = self
            .tabs
            .get(self.active_tab)
            .filter(|session| is_tab_shown && session.read(cx).has_header())
            .cloned()
            .map(|session| {
                session.update(cx, |session, cx| session.render_session_header(room, cx))
            })
            .or(files_header)
            .or_else(|| {
                let is_grid = self.settings_view.is_none() && self.is_grid_shown;
                is_grid.then(|| self.grid.update(cx, |grid, cx| grid.render_title_bar(cx)))
            });
        let has_page_backdrop = self.settings_view.is_some() || self.is_files_shown;
        let has_end = update_mark.is_some() || window_controls.is_some();

        h_flex()
            .relative()
            .flex_none()
            .w_full()
            .h(window_chrome::TITLE_BAR_HEIGHT)
            .items_center()
            .when(!has_page_backdrop, |row| {
                row.child(crate::ui::servers_view::list_backdrop(is_sidebar_shown))
            })
            .when(header.is_some(), |row| {
                row.border_b(rems_from_px(crate::theme::border_width()))
                    .border_color(crate::theme::seam())
            })
            .child(window_chrome::title_margin(leading))
            .child(match header {
                Some(header) => header,
                None => window_chrome::drag_region("title-drag").into_any_element(),
            })
            .child(
                h_flex()
                    .flex_none()
                    .when(has_end, |el| el.pl(rems_from_px(8.)))
                    .pr(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .items_center()
                    .children(update_mark)
                    .children(window_controls),
            )
    }

    /// The message of the last action, over the bottom of the working area: a
    /// result for a few seconds, a failure until it is closed.
    fn render_status_toast(
        &self,
        is_form_shown: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.status.is_empty() {
            return None;
        }
        let toast = crate::ui::float_chrome(h_flex())
            .max_w(rems_from_px(480.))
            .text_size(rems_from_px(13.))
            .text_color(cx.theme().foreground);
        let toast = if self.is_status_error {
            toast
                // Wrapped text needs a set width, not only a maximum.
                .w_full()
                .occlude()
                .pl(rems_from_px(12.))
                .pr(rems_from_px(4.))
                .py(rems_from_px(4.))
                .gap(rems_from_px(8.))
                .items_center()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(rems_from_px(14.))
                        .flex_none()
                        .text_color(cx.theme().danger),
                )
                .child(div().flex_1().min_w_0().child(self.status.clone()))
                .child(
                    controls::icon_button("status-close", Icon::new(IconName::Close), false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.set_status(String::new(), cx))),
                )
        } else {
            toast
                .px(rems_from_px(12.))
                .py(rems_from_px(7.))
                .child(div().min_w_0().truncate().child(self.status.clone()))
        };
        // The host form has its buttons in the bottom 56px.
        let bottom = if is_form_shown { 72. } else { 16. };
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(rems_from_px(bottom))
                .px(rems_from_px(16.))
                .flex()
                .justify_center()
                .child(toast)
                .into_any_element(),
        )
    }

    /// The grid's row in the sidebar, its shortcut and its command.
    fn toggle_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_overlay_open(window, cx) {
            return;
        }
        if self.is_grid_shown {
            self.change_active_tab(self.active_tab, cx);
            self.set_active_tab(self.active_tab, window, cx);
            return;
        }
        if self.grid.read(cx).terminal_count() < 2 {
            return;
        }
        let front = self.tabs.get(self.active_tab).cloned();
        self.is_grid_shown = true;
        self.has_grid_tab = true;
        self.grid
            .update(cx, |grid, cx| grid.show(front.as_ref(), cx));
        self.follow_grid(cx);
        self.focus_front_tab(window, cx);
    }

    /// Its terminals stay open, each in the tab of its host.
    fn close_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.has_grid_tab = false;
        // Not `toggle_grid`: that does nothing under Settings.
        if self.is_grid_shown {
            self.change_active_tab(self.active_tab, cx);
            self.focus_front_tab_if_changed(window, cx);
        }
        cx.notify();
    }

    /// `None` also while that tile waits for its session.
    fn tab_of_active_tile(&self, cx: &App) -> Option<usize> {
        if !self.is_grid_shown {
            return None;
        }
        let session = self.grid.read(cx).active_session(cx)?;
        self.tabs.iter().position(|tab| *tab == session)
    }

    /// The tab of the grid's active tile is the one commands go to.
    fn follow_grid(&mut self, cx: &mut Context<Self>) {
        if self.is_grid_shown && self.grid.read(cx).is_empty() {
            self.has_grid_tab = false;
            self.change_active_tab(self.active_tab, cx);
            return;
        }
        match self.tab_of_active_tile(cx) {
            Some(idx) if idx != self.active_tab => self.set_front_tab(idx, cx),
            _ => self.sync_session_states(cx),
        }
        cx.notify();
    }

    fn on_grid_event(
        &mut self,
        _: &Entity<TerminalGrid>,
        event: &GridEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            GridEvent::Changed => self.follow_grid(cx),
            GridEvent::CloseRequested => self.close_grid(window, cx),
            GridEvent::ReconnectRequested(session) => {
                if let Some(session) = session.upgrade() {
                    self.reconnect_session_asking(&session, window, cx);
                }
            }
            GridEvent::GoToSession(session, tile) => {
                let idx = self.tabs.iter().position(|tab| tab.downgrade() == *session);
                let Some(idx) = idx else { return };
                // The session gets its own panes back first, then this terminal in front.
                self.change_active_tab(idx, cx);
                self.tabs[idx].update(cx, |session, cx| session.show_tile(*tile, cx));
                self.set_active_tab(idx, window, cx);
            }
        }
    }

    fn render_active_tab(&self) -> AnyElement {
        if self.is_grid_shown {
            return self.grid.clone().into_any_element();
        }
        match self.tabs.get(self.active_tab) {
            Some(session) => session.clone().into_any_element(),
            None if self.is_files_shown => self.files_view.clone().into_any_element(),
            None => self
                .servers_view
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
        }
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focus_front_tab_if_changed(window, cx);
        self.drop_covered_tooltip(window, cx);
        if self.next_snippet_run(window, cx).is_some() {
            cx.defer_in(window, |this, window, cx| this.ask_next_snippet(window, cx));
        }
        // The keys came back here (a closed palette, a start with no tabs)
        // while the host list shows: they belong to the list.
        let is_hosts_screen =
            self.active_tab >= self.tabs.len() && !self.is_grid_shown && !self.is_files_shown;
        if is_hosts_screen && self.focus_handle.is_focused(window) {
            self.servers_view.focus_handle(cx).focus(window, cx);
        }
        // Settings navigate from the sidebar, so it shows even if hidden.
        // With the tabs on top it belongs to the host list alone.
        let is_tabs_on_top = Preferences::is_tabs_on_top(cx);
        let has_sidebar = is_hosts_screen || !is_tabs_on_top;
        let is_sidebar_shown =
            (Preferences::is_sidebar_shown(cx) && has_sidebar) || self.settings_view.is_some();
        let sidebar_width = rems_from_px(Preferences::sidebar_width(cx));
        // At a large UI scale the two minimums outgrow the smallest window; the
        // card gives way, or the row would cut off the terminal's right side.
        let window_width = f32::from(window.viewport_size().width) / f32::from(window.rem_size())
            * crate::theme::UI_REM_BASE;
        let beside_card = if is_sidebar_shown {
            crate::preferences::MIN_SIDEBAR_WIDTH + 8.
        } else {
            16.
        };
        let min_card_width = MIN_CARD_WIDTH.min((window_width - beside_card).max(0.));

        let is_main_sidebar = self.settings_view.is_none() || self.is_vault_page_open(cx);
        let sidebar_column = is_sidebar_shown.then(|| {
            div()
                .relative()
                .flex_shrink(1.)
                .min_w(rems_from_px(crate::preferences::MIN_SIDEBAR_WIDTH))
                .w(sidebar_width)
                .h_full()
                .bg(crate::theme::sidebar_background())
                .child(
                    v_flex()
                        .size_full()
                        .when(!is_tabs_on_top, |column| {
                            column.child(self.render_sidebar_title_row(window, cx))
                        })
                        // Settings has a search of its own here, the tab bar has one too.
                        .when(is_main_sidebar && !is_tabs_on_top, |column| {
                            let trigger = window_chrome::palette_trigger(
                                cx,
                                Box::new(cx.listener(|this, _, window, cx| {
                                    this.toggle_command_palette(window, cx)
                                })),
                            );
                            column.child(div().flex_none().px(rems_from_px(8.)).child(trigger))
                        })
                        // Cached like the hosts view: a terminal frame or a
                        // transfer tick redraws this view, and the sidebar has
                        // not changed.
                        .child(
                            div().flex_1().min_h_0().child(
                                self.sidebar
                                    .clone()
                                    .cached(StyleRefinement::default().size_full()),
                            ),
                        ),
                )
                // After the sidebar so its hitbox is on top.
                .child(resize_edge(ResizeEdge::Sidebar))
        });
        let is_settings_screen = self.settings_view.is_some();
        // Under the tab bar a row with nothing in it would only take room.
        // A session has its controls in the tab bar.
        let has_title_row = match is_tabs_on_top {
            true => !is_settings_screen && self.is_files_shown,
            false => !is_hosts_screen || is_settings_screen,
        };
        let title_row = has_title_row.then(|| {
            let sidebar = if is_sidebar_shown {
                Preferences::sidebar_width(cx)
            } else {
                0.
            };
            self.render_title_row(is_sidebar_shown, window_width - sidebar, window, cx)
        });
        // Under Settings the tab or host list in front is not drawn; its
        // sessions keep running.
        let active_body = match &self.settings_view {
            Some(settings) => settings.clone().into_any_element(),
            None => self.render_active_tab(),
        };

        let is_form_shown =
            is_hosts_screen && !is_settings_screen && self.servers_view.read(cx).is_form_open();
        let toast = self.render_status_toast(is_form_shown, cx);

        // Each pane paints its own fill once: the hosts view and a session
        // their own panes, Settings the list's fill under the title row.
        let main_column = if is_hosts_screen && !is_settings_screen {
            div()
                .relative()
                .flex_1()
                .min_w(rems_from_px(min_card_width))
                .h_full()
                .child(active_body)
                .children(toast)
                .into_any_element()
        } else {
            v_flex()
                .relative()
                .flex_1()
                .min_w(rems_from_px(min_card_width))
                .h_full()
                .when(is_settings_screen || self.is_files_shown, |column| {
                    column
                        .child(crate::ui::servers_view::list_backdrop(is_sidebar_shown))
                        .child(crate::ui::servers_view::page_glow())
                })
                .children(title_row)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(active_body),
                )
                .children(toast)
                .into_any_element()
        };

        let tab_bar = is_tabs_on_top.then(|| self.render_tab_bar(window, cx));

        v_flex()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_action(cx.listener(|this, _: &ToggleSettings, window, cx| {
                this.toggle_settings(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewConnection, window, cx| {
                this.leave_settings_for(window, cx, |this, window, cx| {
                    this.show_server_form(FormMode::Add, window, cx)
                });
            }))
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.toggle_command_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitTerminal, window, cx| {
                if !this.is_overlay_open(window, cx) {
                    this.split_terminal(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &JoinTerminals, window, cx| {
                if !this.is_overlay_open(window, cx) {
                    this.join_terminals(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SplitLocalTerminal, window, cx| {
                if !this.is_overlay_open(window, cx) {
                    this.open_local_beside(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenLocalTerminal, window, cx| {
                this.leave_settings_for(window, cx, Self::open_local_terminal);
            }))
            .on_action(cx.listener(|this, _: &NewTerminal, window, cx| {
                this.shortcut_new_terminal(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleGrid, window, cx| this.toggle_grid(window, cx)))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.leave_settings_for(window, cx, Self::show_files);
            }))
            .on_action(cx.listener(|this, _: &ToggleSftpPane, window, cx| {
                this.shortcut_toggle_sftp_pane(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.shortcut_toggle_sidebar(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleServerPanel, window, cx| {
                this.shortcut_toggle_server_panel(window, cx)
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(window, cx)))
            .on_action(cx.listener(|this, _: &About, window, cx| {
                this.open_settings_section(SettingsSection::About, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| {
                this.open_settings_section(SettingsSection::Shortcuts, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SendFeedback, window, cx| {
                if !this.is_vault_locked(cx) {
                    this.show_feedback_dialog(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                if !this.is_overlay_open(window, cx) {
                    this.reopen_closed_tab(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &LockVault, window, cx| {
                this.lock_vault(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &CloseTab, window, cx| this.shortcut_close_tab(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleFilesFocus, window, cx| {
                this.shortcut_toggle_files_focus(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &GoToTerminalFolder, _, cx| this.go_to_terminal_folder(cx)),
            )
            .on_action(
                cx.listener(|this, _: &NextTab, window, cx| this.shortcut_next_tab(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PrevTab, window, cx| this.shortcut_prev_tab(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NextTerminalTab, window, cx| {
                this.shortcut_in_session(window, cx, |session, _, cx| session.step_terminal(1, cx))
            }))
            .on_action(cx.listener(|this, _: &PrevTerminalTab, window, cx| {
                this.shortcut_in_session(window, cx, |session, _, cx| session.step_terminal(-1, cx))
            }))
            .on_action(cx.listener(|this, _: &CloseTerminalTab, window, cx| {
                if this.is_overlay_open(window, cx) {
                    return;
                }
                if let Some(session) = this.tabs.get(this.active_tab).cloned() {
                    session.update(cx, |session, cx| session.close_active_terminal(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FocusNextPane, window, cx| {
                this.shortcut_in_session(window, cx, |session, _, cx| session.step_pane(1, cx))
            }))
            .on_action(cx.listener(|this, _: &FocusPreviousPane, window, cx| {
                this.shortcut_in_session(window, cx, |session, _, cx| session.step_pane(-1, cx))
            }))
            .on_action(cx.listener(|this, _: &ActivateTab1, window, cx| {
                this.shortcut_activate_tab(0, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab2, window, cx| {
                this.shortcut_activate_tab(1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab3, window, cx| {
                this.shortcut_activate_tab(2, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab4, window, cx| {
                this.shortcut_activate_tab(3, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab5, window, cx| {
                this.shortcut_activate_tab(4, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab6, window, cx| {
                this.shortcut_activate_tab(5, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab7, window, cx| {
                this.shortcut_activate_tab(6, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab8, window, cx| {
                this.shortcut_activate_tab(7, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateTab9, window, cx| {
                this.shortcut_activate_tab(8, window, cx)
            }))
            .on_drag_move(cx.listener(|_, event: &DragMoveEvent<ResizeEdge>, _, cx| {
                if *event.drag(cx) != ResizeEdge::Sidebar {
                    return;
                }
                // The sidebar starts at the row's left edge.
                let width = (event.event.position.x - event.bounds.left()).min(
                    event.bounds.size.width - px(MIN_CARD_WIDTH + 8.) * crate::theme::rem_scale(cx),
                );
                ResizeEdge::Sidebar.set_width(f32::from(width), cx);
                cx.notify();
            }))
            .children(tab_bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_stretch()
                    .children(sidebar_column)
                    .child(main_column),
            )
            .child(self.auto_lock.mouse_watch())
            .child(self.agent_question.clone())
            .when_some(self.command_palette.as_ref(), |el, sl| el.child(sl.clone()))
    }
}

/// A snippet on its way to a session's shell.
struct SnippetRun {
    session: WeakEntity<ServerSession>,
    server_id: Uuid,
    snippet_id: Uuid,
    template: Template,
    /// The host's startup snippet: nobody pressed Run for it.
    is_startup: bool,
    /// What is typed. `None` until its variables are filled in.
    script: Option<String>,
    /// Has a full-screen program open, and the user is to be asked about it.
    unclear_terminal: Option<EntityId>,
    /// The user said yes to typing into the program there.
    allowed_terminal: Option<EntityId>,
}

impl SnippetRun {
    /// The shell it goes to, while the session is connected.
    fn shell(&self, cx: &App) -> Option<crate::shell::ShellHandle> {
        let session = self.session.upgrade()?;
        let session = session.read(cx);
        session.shell_handle(cx).filter(|_| session.is_connected())
    }

    fn terminal(&self, cx: &App) -> Option<EntityId> {
        let session = self.session.upgrade()?;
        let terminal = session.read(cx).server_terminal(cx)?;
        Some(terminal.entity_id())
    }
}

/// Type a script into a shell and press enter for it.
fn send_script(shell: crate::shell::ShellHandle, content: String, cx: &mut Context<AppView>) {
    let mut bytes = content.into_bytes();
    bytes.push(b'\r');
    cx.spawn(async move |_, _| {
        shell.send_input(bytes).await;
    })
    .detach();
}

/// A new vault entry for a quick-connected host: named after the host, signed
/// in through the SSH agent, everything else left at its default.
fn quick_connect_entry(
    username: String,
    host: String,
    port: u16,
    jump_host: Option<Uuid>,
) -> ServerEntry {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    ServerEntry {
        id: Uuid::new_v4(),
        label: host.clone(),
        host,
        port,
        username,
        auth: AuthMethod::Agent,
        notes: None,
        os: None,
        last_opened_at: None,
        host_key_fingerprint: None,
        last_remote_dir: None,
        last_local_dir: None,
        group: None,
        tags: Vec::new(),
        proxy: crate::vault::ProxyChoice::Default,
        jump_host,
        forwards: Vec::new(),
        startup_snippet: None,
        snippets: Vec::new(),
        forward_agent: false,
        forward_x11: false,
        proxy_command: None,
        color: None,
        totp: None,
        is_tmux: false,
        had_extras: false,
        is_legacy: false,
        text_encoding: None,
        had_legacy: false,
        created_at: now,
        updated_at: now,
    }
}

/// What a session that is connected again by hand takes over from the one it replaces.
#[derive(Default)]
struct ReplacedSession {
    is_sftp_hidden: Option<bool>,
    forwards: Vec<ForwardRuntime>,
    tmux_sessions: Vec<usize>,
    screens: Vec<OldScreen>,
}

/// The form does not know the detected OS, recency, the last shown SFTP folders or the
/// trusted host key; they come from the stored entry.
fn keep_stored_fields(entry: &mut ServerEntry, stored: ServerEntry, is_team_host: bool) {
    // A different address is a different server and must be confirmed again.
    if stored.host == entry.host && stored.port == entry.port {
        entry.host_key_fingerprint = stored.host_key_fingerprint;
    }
    entry.os = stored.os;
    entry.last_opened_at = stored.last_opened_at;
    entry.last_local_dir = stored.last_local_dir;
    entry.last_remote_dir = stored.last_remote_dir;
    // The host may have become shared while the form was open: a proxy of this
    // vault and the code secret must not go to the team.
    if is_team_host {
        entry.proxy = stored.proxy;
        entry.totp = None;
    }
}

/// What a session shows and logs about the host it is connected to.
fn connection_info(entry: &ServerEntry) -> Connection {
    Connection {
        id: entry.id.to_string(),
        name: entry.label.clone(),
        host: entry.host.clone(),
        port: entry.port,
        username: entry.username.clone(),
    }
}

/// A host's saved forwards as the runtime list a session tracks. Each starts
/// out stopped: nothing is bound until the connection is up. A team host's
/// never start by themselves: anyone in the team could open ports on this computer.
fn forward_runtimes(entry: &ServerEntry, is_team_host: bool) -> Vec<ForwardRuntime> {
    entry
        .forwards
        .iter()
        .map(|forward| ForwardRuntime {
            spec: forward.spec(),
            name: forward.name.clone(),
            auto_start: forward.auto_start && !is_team_host,
            is_session_only: false,
            state: ForwardState::Stopped { reason: None },
            is_wanted: forward.auto_start && !is_team_host,
            bind_tries_left: 0,
        })
        .collect()
}

fn transfer_notification_title(kind: TransferKind, is_failed: bool) -> &'static str {
    match (kind, is_failed) {
        (TransferKind::Upload, true) => tr("Upload failed"),
        (TransferKind::Download, true) => tr("Download failed"),
        (TransferKind::Copy, true) => tr("Copy failed"),
        (TransferKind::Upload, false) => tr("Upload finished"),
        (TransferKind::Download, false) => tr("Download finished"),
        (TransferKind::Copy, false) => tr("Copy finished"),
    }
}

/// The active index after the tab at `closed` is removed from `tab_count`
/// tabs. The home view sits past the last tab and stays in front when it was.
fn active_tab_after_close(active: usize, closed: usize, tab_count: usize) -> usize {
    let remaining = tab_count - 1;
    if active >= tab_count {
        return remaining;
    }
    if active > closed {
        return active - 1;
    }
    // The last tab was in front and was closed: the one before it takes over.
    active.min(remaining.saturating_sub(1))
}

/// Tab to show after "next tab". The home view sits past the last tab
/// (`active >= tab_count`); from there the cycle enters at the first tab.
fn next_tab_index(active: usize, tab_count: usize) -> Option<usize> {
    if tab_count == 0 {
        return None;
    }
    if active >= tab_count {
        return Some(0);
    }
    Some((active + 1) % tab_count)
}

fn is_host_hidden(server_id: &str, cx: &App) -> bool {
    Uuid::parse_str(server_id).is_ok_and(|id| hidden_hosts::is_hidden(id, cx))
}

/// Where `tab` sits in `order`; past the end for the home view, which has no tab.
fn position_in(order: &[usize], tab: usize) -> usize {
    order
        .iter()
        .position(|ix| *ix == tab)
        .unwrap_or(order.len())
}

/// Tab to show after "previous tab". From the home view the cycle enters at
/// the last tab.
fn prev_tab_index(active: usize, tab_count: usize) -> Option<usize> {
    if tab_count == 0 {
        return None;
    }
    if active == 0 || active >= tab_count {
        return Some(tab_count - 1);
    }
    Some(active - 1)
}

/// Apply the answer about `local` on the session's browser of now: a reconnect
/// may have replaced the one there when the dialog opened. A dialog answered
/// before does nothing.
fn answer_conflict(
    session: &WeakEntity<ServerSession>,
    local: &std::path::Path,
    cx: &mut App,
    answer: impl FnOnce(&mut SftpBrowser, PathBuf, &mut Context<SftpBrowser>),
) {
    let Some(session) = session.upgrade() else {
        return;
    };
    if !session.update(cx, |session, cx| session.conflict_resolved(local, cx)) {
        return;
    }
    if let Some(browser) = session.read(cx).browser.clone() {
        browser.update(cx, |browser, cx| answer(browser, local.to_path_buf(), cx));
    }
}

/// Title, message and main button for a file whose version on the host is another one.
/// `is_cut`: the last save from here did not finish.
fn conflict_texts(filename: &str, is_cut: bool) -> (String, String, &'static str) {
    if is_cut {
        return (
            trf!("{filename} was not saved completely", filename = filename),
            trf!(
                "The last save of \"{filename}\" did not finish, so the file on the host may be cut off. Your version is on this computer.",
                filename = filename
            ),
            tr("Upload again"),
        );
    }
    (
        trf!("{filename} changed on the host", filename = filename),
        trf!(
            "\"{filename}\" changed on the host while you were editing it here.",
            filename = filename
        ),
        tr("Overwrite on host"),
    )
}

type ReopenAnswer = Box<dyn FnOnce(&mut SftpBrowser, PathBuf, &mut Context<SftpBrowser>)>;

/// What is lost or left behind when `session` closes, one sentence each.
fn session_losses(session: &ServerSession, closing: Closing, cx: &App) -> Vec<String> {
    let name = session.conn_info.display_name();
    let programs = session.full_screen_count(cx);
    let (transfers, paused) = session.transfer_counts();
    let work = running_work_note(transfers, programs, Some(name), closing);
    let mut losses: Vec<String> = work.into_iter().chain(paused_note(paused)).collect();
    losses.extend(unsent_note(session.unsent_edits(cx), name));
    losses
}

fn unsent_note(count: usize, host: &str) -> Option<String> {
    (count > 0).then(|| {
        trn!(
            count,
            "{count} edited file was not uploaded to {host}. It stays on this computer.",
            "{count} edited files were not uploaded to {host}. They stay on this computer.",
            host = host
        )
    })
}

/// Stays until closed: with the host gone, nothing else leads to these files.
fn show_unsent_toast(files: UnsentFiles, window: &mut Window, cx: &mut App) {
    let (message, label) = unsent_toast_text(files.count, &files.host);
    let toast = Notification::warning(message)
        .autohide(false)
        .action(move |_, _, _| {
            let path = files.path.clone();
            Button::new("show-unsent")
                .small()
                .h(rems_from_px(24.))
                .ghost()
                .child(label)
                .on_click(move |_, _, cx| cx.reveal_path(&path))
        });
    window.push_notification(toast, cx);
}

/// The message and the button of the toast.
fn unsent_toast_text(count: usize, host: &str) -> (String, &'static str) {
    let message = trn!(
        count,
        "{count} edited file from {host} was not uploaded",
        "{count} edited files from {host} were not uploaded",
        host = host
    );
    let label = match count {
        1 => tr("Show file"),
        _ => tr("Show files"),
    };
    (message, label)
}

fn apply_synced_settings(remote: &SettingsState, window: &mut Window, cx: &mut App) {
    SyncService::global(cx).update(cx, |service, cx| service.take_synced_settings(remote, cx));
    crate::ui::keymap::apply(cx);
    crate::ui::settings::apply_appearance(window, cx);
}

/// Stays until answered. "Not now" and closing both skip this version for good.
fn show_synced_settings_toast(
    message: String,
    remote: SettingsState,
    window: &mut Window,
    cx: &mut App,
) {
    let version = remote.version;
    let toast = Notification::new()
        .message(message)
        .id::<SyncedSettingsToast>()
        .autohide(false)
        .content(move |_, _, cx| {
            let remote = remote.clone();
            h_flex()
                .gap_2()
                .mt_2()
                .child(
                    Button::new("synced-settings-apply")
                        .small()
                        .h(rems_from_px(24.))
                        .primary()
                        .child(tr("Apply"))
                        .on_click(cx.listener(move |note, _, window, cx| {
                            apply_synced_settings(&remote, window, cx);
                            note.dismiss(window, cx);
                        })),
                )
                .child(
                    Button::new("synced-settings-skip")
                        .small()
                        .h(rems_from_px(24.))
                        .ghost()
                        .child(tr("Not now"))
                        .on_click(cx.listener(|note, _, window, cx| note.dismiss(window, cx))),
                )
                .into_any_element()
        })
        .on_close(move |_, cx| settings_sync::mark_applied(version, cx));
    window.push_notification(toast, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsent_toast_counts_the_files_of_the_deleted_host() {
        assert_eq!(
            unsent_toast_text(1, "web"),
            (
                "1 edited file from web was not uploaded".to_string(),
                "Show file"
            )
        );
        assert_eq!(
            unsent_toast_text(3, "web"),
            (
                "3 edited files from web were not uploaded".to_string(),
                "Show files"
            )
        );
    }

    #[test]
    fn transfer_notification_title_names_the_kind_and_the_end() {
        assert_eq!(
            transfer_notification_title(TransferKind::Copy, false),
            "Copy finished"
        );
        assert_eq!(
            transfer_notification_title(TransferKind::Copy, true),
            "Copy failed"
        );
        assert_eq!(
            transfer_notification_title(TransferKind::Upload, true),
            "Upload failed"
        );
        assert_eq!(
            transfer_notification_title(TransferKind::Download, false),
            "Download finished"
        );
    }

    #[test]
    fn an_edit_saves_the_proxy_but_never_into_a_team_host() {
        use crate::vault::ProxyChoice;
        let mut stored = quick_connect_entry("root".into(), "web".into(), 22, None);
        stored.host_key_fingerprint = Some("SHA256:abc".into());
        stored.proxy = ProxyChoice::Direct;
        let mut edited = stored.clone();
        edited.host_key_fingerprint = None;
        edited.proxy = ProxyChoice::Use(Uuid::new_v4());

        let mut own = edited.clone();
        keep_stored_fields(&mut own, stored.clone(), false);
        assert_eq!(own.proxy, edited.proxy);
        assert_eq!(own.host_key_fingerprint, stored.host_key_fingerprint);

        let mut moved = edited.clone();
        moved.port = 2222;
        keep_stored_fields(&mut moved, stored.clone(), true);
        assert_eq!(moved.proxy, ProxyChoice::Direct);
        assert_eq!(moved.host_key_fingerprint, None);
    }

    #[test]
    fn the_form_owns_the_color_the_code_secret_and_tmux() {
        let mut stored = quick_connect_entry("root".into(), "web".into(), 22, None);
        stored.totp = Some("OLD".into());
        stored.is_tmux = true;
        stored.color = Some(1);
        let mut edited = quick_connect_entry("root".into(), "web".into(), 22, None);
        edited.totp = Some("NEW".into());
        keep_stored_fields(&mut edited, stored.clone(), false);
        assert_eq!(edited.totp.as_deref(), Some("NEW"));
        assert_eq!((edited.color, edited.is_tmux), (None, false));
        // Shared with a team while the form was open.
        keep_stored_fields(&mut edited, stored.clone(), true);
        assert_eq!(edited.totp, None);
        keep_stored_fields(&mut edited, stored, false);
        assert_eq!(edited.totp, None);
    }

    #[test]
    fn unsent_note_counts_one_file_and_many() {
        assert_eq!(unsent_note(0, "web-prod"), None);
        assert_eq!(
            unsent_note(1, "web-prod").as_deref(),
            Some("1 edited file was not uploaded to web-prod. It stays on this computer.")
        );
        assert_eq!(
            unsent_note(3, "web-prod").as_deref(),
            Some("3 edited files were not uploaded to web-prod. They stay on this computer.")
        );
    }

    #[test]
    fn closing_a_tab_from_the_home_view_stays_on_the_home_view() {
        assert_eq!(active_tab_after_close(3, 0, 3), 2);
        assert_eq!(active_tab_after_close(1, 0, 1), 0);
    }

    #[test]
    fn closing_a_tab_keeps_the_same_session_in_front() {
        assert_eq!(active_tab_after_close(2, 0, 3), 1);
        assert_eq!(active_tab_after_close(0, 2, 3), 0);
    }

    #[test]
    fn closing_the_tab_in_front_shows_its_neighbour() {
        assert_eq!(active_tab_after_close(1, 1, 3), 1);
        assert_eq!(active_tab_after_close(2, 2, 3), 1);
        assert_eq!(active_tab_after_close(0, 0, 1), 0);
    }

    #[test]
    fn tab_cycling_does_nothing_without_tabs() {
        assert_eq!(next_tab_index(0, 0), None);
        assert_eq!(prev_tab_index(0, 0), None);
    }

    #[test]
    fn tab_cycling_wraps_around() {
        assert_eq!(next_tab_index(0, 3), Some(1));
        assert_eq!(next_tab_index(2, 3), Some(0));
        assert_eq!(prev_tab_index(2, 3), Some(1));
        assert_eq!(prev_tab_index(0, 3), Some(2));
        assert_eq!(next_tab_index(0, 1), Some(0));
        assert_eq!(prev_tab_index(0, 1), Some(0));
    }

    #[test]
    fn tab_cycling_from_home_enters_at_the_ends() {
        assert_eq!(next_tab_index(3, 3), Some(0));
        assert_eq!(prev_tab_index(3, 3), Some(2));
    }
}
