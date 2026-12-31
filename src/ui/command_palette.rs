use gpui::prelude::*;
use gpui::{
    actions, div, relative, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, KeyBinding, MouseButton, ScrollHandle, SharedString, Window,
};
use gpui_component::{
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex, ActiveTheme as _, Icon, IconName,
};
use uuid::Uuid;

use crate::host_tools::{Programs, Tool};
use crate::i18n::tr;
use crate::preferences::{Preferences, ThemePreference};
use crate::ssh_target::{find_saved_host, find_saved_host_by_name, parse_ssh_target, SshTarget};
use crate::theme as flint_theme;
use crate::ui::file_pane::{self, PaneKind};
use crate::ui::hidden_hosts;
use crate::ui::host_icon::host_icon;
use crate::ui::keymap;
use crate::ui::server_panel::ServerTools;
use crate::ui::VaultState;
use crate::ui::{float_chrome, rems_from_px, window_chrome};
use crate::vault::{ServerEntrySummary, Snippet};
use crate::{key, trf};

actions!(command_palette, [Close, Up, Down, Activate]);

/// Most snippets to surface in the "Recent" section; the rest fall through to
/// the regular "Snippets" list.
const RECENT_CAP: usize = 5;

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("CommandPalette")),
        KeyBinding::new("up", Up, Some("CommandPalette")),
        KeyBinding::new("down", Down, Some("CommandPalette")),
        KeyBinding::new("enter", Activate, Some("CommandPalette")),
    ]);
}

pub enum CommandPaletteEvent {
    Close,
    /// Open this server in a tab (no snippet attached).
    OpenServer(Uuid),
    /// Connect to an address typed into the search box. The user is always set.
    QuickConnect(SshTarget),
    /// Run the snippet on the active session (`None`) or on the given
    /// server, opening it first if needed.
    RunSnippet {
        snippet_id: Uuid,
        server_id: Option<Uuid>,
    },
    RunCommand(PaletteCommand),
    /// What the left file pane should show: this computer (`None`) or a
    /// saved server.
    LeftSourcePicked(Option<Uuid>),
    /// The host the key of a `new_host_picker_for_key` palette goes to.
    HostPickedForKey(Uuid),
    /// The host of a `new_host_picker_for_forward` palette.
    HostPickedForForward(Uuid),
}

/// An app action the palette can run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaletteCommand {
    NewHost,
    ImportHosts,
    OpenSettings,
    LockVault,
    SetTheme(ThemePreference),
    ToggleSidebar,
    NewTerminal,
    ToggleSftpPane,
    ToggleServerPanel,
    FocusFiles,
    GoToTerminalFolder,
    CloseSession,
    ReopenClosedTab,
    ReconnectSession,
    ChooseLeftSource,
    OpenLocalTerminal,
    SplitTerminal,
    JoinTerminals,
    LocalTerminalBeside,
    SwapPanes,
    ToggleGrid,
    ShowFiles,
    SetUpCommandMarks,
    ShowTool(Tool),
}

struct CommandSpec {
    command: PaletteCommand,
    label: &'static str,
    /// Extra words the search matches; never shown.
    keywords: &'static str,
    note: &'static str,
    /// The `keymap` command whose chord the row shows.
    shortcut: Option<&'static str>,
    /// Only listed while a session tab is active.
    needs_session: bool,
}

const COMMANDS: [CommandSpec; 30] = [
    CommandSpec {
        command: PaletteCommand::OpenLocalTerminal,
        label: key!("Local terminal"),
        keywords: "this computer shell zsh bash mac laptop new tab",
        note: "",
        shortcut: Some("tabs.local_terminal"),
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::NewHost,
        label: key!("New host"),
        keywords: "add server connection",
        note: "",
        shortcut: Some("app.new_host"),
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::ImportHosts,
        label: key!("Import hosts"),
        keywords: "config putty termius csv mobaxterm xshell securecrt",
        note: "",
        shortcut: None,
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::OpenSettings,
        label: key!("Settings"),
        keywords: "preferences options",
        note: "",
        shortcut: Some("app.settings"),
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::LockVault,
        label: key!("Lock vault"),
        keywords: "hide secure",
        note: key!("sessions stay connected"),
        shortcut: Some("app.lock"),
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::SetTheme(ThemePreference::Dark),
        label: key!("Theme: Dark"),
        keywords: "appearance color",
        note: "",
        shortcut: None,
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::SetTheme(ThemePreference::Light),
        label: key!("Theme: Light"),
        keywords: "appearance color",
        note: "",
        shortcut: None,
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::SetTheme(ThemePreference::System),
        label: key!("Theme: System"),
        keywords: "appearance color auto",
        note: "",
        shortcut: None,
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::ToggleSidebar,
        label: key!("Show or hide sidebar"),
        keywords: "toggle hosts list panel collapse",
        note: "",
        shortcut: Some("app.toggle_sidebar"),
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::NewTerminal,
        label: key!("New terminal"),
        keywords: "shell tab another second",
        note: key!("same connection, no new login"),
        shortcut: Some("tabs.new_terminal"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::SplitTerminal,
        label: key!("Split terminal"),
        keywords: "pane side by side two several shells",
        note: "",
        shortcut: Some("tabs.split"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::LocalTerminalBeside,
        label: key!("Local terminal beside"),
        keywords: "this computer shell mac laptop split pane side by side",
        note: key!("next to the server's, in the same tab"),
        shortcut: Some("tabs.local_beside"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ToggleGrid,
        label: key!("Show or leave terminal grid"),
        keywords: "tile broadcast several shells side by side wall",
        note: key!("terminals of all sessions at once"),
        shortcut: Some("tabs.grid"),
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::ShowFiles,
        label: "SFTP",
        keywords: "files transfer copy between servers panes ftp scp",
        note: key!("files of several servers side by side"),
        shortcut: Some("tabs.sftp"),
        needs_session: false,
    },
    // This and the next are only listed while the terminals are split; see `matching_commands`.
    CommandSpec {
        command: PaletteCommand::JoinTerminals,
        label: key!("Join terminals"),
        keywords: "unsplit split pane one single close",
        note: key!("the others stay open as tabs"),
        shortcut: Some("tabs.join"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::SwapPanes,
        label: key!("Swap panes"),
        keywords: "split left right side switch move local",
        note: key!("the active one changes places with the next"),
        shortcut: None,
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ToggleSftpPane,
        label: key!("Show or hide files"),
        keywords: "toggle sftp panes browser full height terminal",
        note: "",
        shortcut: Some("tabs.toggle_files"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ToggleServerPanel,
        label: key!("Show or hide server panel"),
        keywords: "inspector metrics cpu memory disk monitor stats",
        note: "",
        shortcut: Some("tabs.server_panel"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::FocusFiles,
        label: key!("Focus files"),
        keywords: "sftp panes browser keyboard",
        note: key!("the same key goes back to the terminal"),
        shortcut: Some("tabs.focus_files"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::GoToTerminalFolder,
        label: key!("Go to the terminal's folder"),
        keywords: "files cd pwd current directory follow shell",
        note: "",
        shortcut: Some("tabs.terminal_folder"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ChooseLeftSource,
        label: key!("Left pane: choose source\u{2026}"),
        keywords: "files another server local computer copy between",
        note: "",
        shortcut: None,
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::CloseSession,
        label: key!("Close session"),
        keywords: "tab disconnect",
        note: "",
        shortcut: Some("tabs.close"),
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ReopenClosedTab,
        label: key!("Reopen closed tab"),
        keywords: "restore undo host last",
        note: "",
        shortcut: Some("tabs.reopen"),
        needs_session: false,
    },
    CommandSpec {
        command: PaletteCommand::ReconnectSession,
        label: key!("Reconnect session"),
        keywords: "tab restart",
        note: key!("closes the tab and connects again"),
        shortcut: None,
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::SetUpCommandMarks,
        label: key!("Set up command marks"),
        keywords: "shell integration notify finished status bash zsh prompt",
        note: key!("shows when a command finishes"),
        shortcut: None,
        needs_session: true,
    },
    // Last: they may come a moment later, and must not move the row that is selected.
    CommandSpec {
        command: PaletteCommand::ShowTool(Tool::Docker),
        label: key!("Containers"),
        keywords: "docker podman images",
        note: "",
        shortcut: None,
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ShowTool(Tool::Services),
        label: key!("Services"),
        keywords: "systemd units daemon",
        note: "",
        shortcut: None,
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ShowTool(Tool::Processes),
        label: key!("Processes"),
        keywords: "top htop kill cpu memory",
        note: "",
        shortcut: None,
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ShowTool(Tool::Ports),
        label: key!("Open ports"),
        keywords: "listen network",
        note: "",
        shortcut: None,
        needs_session: true,
    },
    CommandSpec {
        command: PaletteCommand::ShowTool(Tool::Tmux),
        label: key!("tmux sessions"),
        keywords: "attach detach",
        note: "",
        shortcut: None,
        needs_session: true,
    },
];

/// What was on screen when the palette opened.
#[derive(Clone, Copy, Default)]
pub struct PaletteFront {
    /// Of a saved host. A local terminal has no use for the session commands.
    pub has_session: bool,
    pub is_split: bool,
    /// The terminal grid, not a session.
    pub is_grid: bool,
    pub has_several_terminals: bool,
    /// What the host of a connected session has.
    pub programs: Programs,
}

/// What the palette is currently showing.
enum Mode {
    /// Hosts, snippets and commands.
    Main,
    /// "Choose a host to run `snippet_name`": only hosts listed.
    PickServerForSnippet {
        snippet_id: Uuid,
        snippet_name: String,
        /// The snippet was picked in this palette, so Escape goes back to it.
        can_go_back: bool,
    },
    /// "Choose what the left file pane shows": this computer, then the hosts
    /// other than the session's own. `None` for a pane of the SFTP tab.
    PickLeftSource { session_server_id: Option<Uuid> },
    /// "Choose a host to export `key_name` to": only hosts listed.
    PickHostForKey { key_name: String },
    /// "Choose the host to forward ports of": only hosts listed.
    PickHostForForward,
}

/// One render-ready item in the palette list.
enum PaletteItem {
    Connect(ConnectRow),
    Host(HostRow),
    Snippet(SnippetRow),
    Command(&'static CommandSpec),
    /// The local disk, as a source for the left file pane.
    ThisComputer,
}

pub(crate) struct ConnectRow {
    pub target: SshTarget,
    /// A host with this login, address and port is already in the vault, so
    /// Enter opens it instead of saving a new one.
    is_saved: bool,
    /// No user was typed and no saved host has this name, so the local user
    /// name was filled in. Such a row is a guess and must not take Enter away
    /// from a real match (`ssh re` while looking for a snippet "ssh restart").
    pub is_user_guessed: bool,
}

struct HostRow {
    id: Uuid,
    label: String,
    sub: String,
    /// What the connection probe found, for the system's mark.
    os: Option<String>,
    is_connected: bool,
}

struct SnippetRow {
    id: Uuid,
    name: String,
    description: Option<String>,
}

/// What the main list shows, before it is put in order.
struct MainRows {
    connect: Option<ConnectRow>,
    hosts: Vec<HostRow>,
    host_snippets: Vec<SnippetRow>,
    recent: Vec<SnippetRow>,
    others: Vec<SnippetRow>,
    commands: Vec<&'static CommandSpec>,
}

pub struct CommandPalette {
    focus_handle: FocusHandle,
    vault_state: Entity<VaultState>,
    search: Entity<InputState>,
    selected_ix: usize,
    scroll_handle: ScrollHandle,
    mode: Mode,
    has_active_server: bool,
    front: PaletteFront,
    /// The server whose tab is active, if any. Snippets recently run on it are
    /// surfaced ahead of the other snippets.
    active_server_id: Option<Uuid>,
    /// Ids of the servers with an open tab, as strings. They get the green dot.
    connected_server_ids: std::collections::HashSet<String>,
    /// The row count and section starts the last render showed. The arrow keys
    /// work from these instead of building every row again.
    shown_count: usize,
    shown_sections: Vec<(SharedString, usize)>,
}

impl CommandPalette {
    pub fn new(
        vault_state: Entity<VaultState>,
        has_active_server: bool,
        front: PaletteFront,
        active_server_id: Option<Uuid>,
        connected_server_ids: std::collections::HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = Self::with_mode(
            vault_state,
            Mode::Main,
            tr("Search hosts, snippets, commands, or type user@host\u{2026}"),
            has_active_server,
            active_server_id,
            connected_server_ids,
            window,
            cx,
        );
        Self { front, ..palette }
    }

    /// Lists what the host has, also when it says so only now.
    pub(crate) fn follow_tools(&mut self, tools: &Entity<ServerTools>, cx: &mut Context<Self>) {
        self.front.programs = tools.read(cx).programs();
        cx.observe(tools, |this, tools, cx| {
            this.front.programs = tools.read(cx).programs();
            cx.notify();
        })
        .detach();
        tools.update(cx, |tools, _| tools.look_for_programs());
    }

    /// A palette that only picks what the left file pane of the session on
    /// `session_server_id` shows, or a pane of the SFTP tab (`None`).
    pub fn new_left_source_picker(
        vault_state: Entity<VaultState>,
        session_server_id: Option<Uuid>,
        connected_server_ids: std::collections::HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(
            vault_state,
            Mode::PickLeftSource { session_server_id },
            tr("Search hosts\u{2026}"),
            true,
            session_server_id,
            connected_server_ids,
            window,
            cx,
        )
    }

    /// A palette that only picks the host a snippet runs on.
    pub fn new_host_picker_for_snippet(
        vault_state: Entity<VaultState>,
        snippet_id: Uuid,
        snippet_name: String,
        connected_server_ids: std::collections::HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(
            vault_state,
            Mode::PickServerForSnippet {
                snippet_id,
                snippet_name,
                can_go_back: false,
            },
            tr("Search hosts\u{2026}"),
            false,
            None,
            connected_server_ids,
            window,
            cx,
        )
    }

    /// A palette that only picks the host a key is added to.
    pub fn new_host_picker_for_key(
        vault_state: Entity<VaultState>,
        key_name: String,
        connected_server_ids: std::collections::HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(
            vault_state,
            Mode::PickHostForKey { key_name },
            tr("Search hosts\u{2026}"),
            false,
            None,
            connected_server_ids,
            window,
            cx,
        )
    }

    /// A palette that only picks the host a new forward is of.
    pub fn new_host_picker_for_forward(
        vault_state: Entity<VaultState>,
        connected_server_ids: std::collections::HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(
            vault_state,
            Mode::PickHostForForward,
            tr("Search hosts\u{2026}"),
            false,
            None,
            connected_server_ids,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_mode(
        vault_state: Entity<VaultState>,
        mode: Mode,
        placeholder: &'static str,
        has_active_server: bool,
        active_server_id: Option<Uuid>,
        connected_server_ids: std::collections::HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let focus_handle = cx.focus_handle();
        search.update(cx, |s, cx| s.focus(window, cx));

        cx.observe(&vault_state, |this, _, cx| this.select(0, cx))
            .detach();

        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.select(0, cx);
            }
        })
        .detach();

        Self {
            focus_handle,
            vault_state,
            search,
            selected_ix: 0,
            scroll_handle: ScrollHandle::new(),
            mode,
            has_active_server,
            front: PaletteFront::default(),
            active_server_id,
            connected_server_ids,
            shown_count: 0,
            shown_sections: Vec::new(),
        }
    }

    fn query(&self, cx: &App) -> String {
        self.search
            .read(cx)
            .value()
            .to_string()
            .to_lowercase()
            .trim()
            .to_string()
    }

    /// The address in the search box, if it reads as one. Parsed from the raw
    /// text: `query()` lowercases, and user names are case-sensitive.
    fn connect_row(&self, cx: &App) -> Option<ConnectRow> {
        let target = parse_ssh_target(&self.search.read(cx).value())?;
        let entries = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_entries().ok())
            .unwrap_or_default();
        connect_row_for(target, &entries, local_user_name())
    }

    fn host_rows(&self, cx: &App) -> Vec<HostRow> {
        let mut entries: Vec<ServerEntrySummary> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_entries().ok())
            .unwrap_or_default();
        let q = self.query(cx);
        entries.sort_by_cached_key(recent_first);
        entries
            .into_iter()
            .filter(|e| !hidden_hosts::is_hidden(e.id, cx) && host_matches(e, &q))
            .map(|e| {
                let label = if e.label.is_empty() {
                    e.host.clone()
                } else {
                    e.label
                };
                let sub = crate::ui::ssh_address(&e.username, &e.host, e.port);
                let is_connected = self.connected_server_ids.contains(&e.id.to_string());
                HostRow {
                    id: e.id,
                    label,
                    sub,
                    os: e.os.filter(|os| !os.trim().is_empty()),
                    is_connected,
                }
            })
            .collect()
    }

    /// Snippets matching the query, ranked most-relevant first (snippets run on
    /// the active server ahead of the rest; never-used fall back to last-edited).
    fn ranked_snippets(&self, cx: &App) -> Vec<Snippet> {
        let all: Vec<Snippet> = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.list_snippets().ok())
            .unwrap_or_default();
        let q = self.query(cx);
        let mut name_hits = Vec::new();
        let mut desc_hits = Vec::new();
        for s in all {
            if q.is_empty() || s.name.to_lowercase().contains(&q) {
                name_hits.push(s);
            } else if s
                .description
                .as_deref()
                .map(|d| d.to_lowercase().contains(&q))
                .unwrap_or(false)
            {
                desc_hits.push(s);
            }
        }
        let active = self.active_server_id;
        let by_recency =
            |a: &Snippet, b: &Snippet| snippet_rank(a, active).cmp(&snippet_rank(b, active));
        name_hits.sort_by(by_recency);
        desc_hits.sort_by(by_recency);
        name_hits.extend(desc_hits);
        name_hits
    }

    /// The active host's own snippets matching the query, as rows. The
    /// script's first line stands in for a description.
    fn host_snippet_rows(&self, cx: &App) -> Vec<SnippetRow> {
        let Some(server_id) = self.active_server_id else {
            return Vec::new();
        };
        let Some(entry) = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vm| vm.get_entry(server_id).ok())
        else {
            return Vec::new();
        };
        let q = self.query(cx);
        entry
            .snippets
            .into_iter()
            .filter(|s| {
                q.is_empty()
                    || s.name.to_lowercase().contains(&q)
                    || s.script.to_lowercase().contains(&q)
            })
            .map(|s| SnippetRow {
                id: s.id,
                description: s.script.lines().next().map(str::to_string),
                name: s.name,
            })
            .collect()
    }

    /// True when this snippet has been run on the currently-active server.
    fn is_recent_on_active(&self, s: &Snippet) -> bool {
        match self.active_server_id {
            Some(srv) => s.usages.iter().any(|u| u.server_id == srv),
            None => false,
        }
    }

    /// The items in view order, and for each section its label and the index
    /// of its first item.
    fn items(&self, cx: &App) -> (Vec<PaletteItem>, Vec<(SharedString, usize)>) {
        match &self.mode {
            Mode::Main => {
                let hosts = self.host_rows(cx);
                // Snippets used on the active server get their own "Recent"
                // section; the overflow and everything else drop into the
                // regular "Snippets" section.
                let (mut recent, mut others): (Vec<Snippet>, Vec<Snippet>) = self
                    .ranked_snippets(cx)
                    .into_iter()
                    .partition(|s| self.is_recent_on_active(s));
                if recent.len() > RECENT_CAP {
                    let overflow = recent.split_off(RECENT_CAP);
                    others.splice(0..0, overflow);
                }
                in_sections(MainRows {
                    connect: self.connect_row(cx),
                    hosts,
                    host_snippets: self.host_snippet_rows(cx),
                    recent: recent.into_iter().map(snippet_row).collect(),
                    others: others.into_iter().map(snippet_row).collect(),
                    commands: matching_commands(&self.query(cx), self.front),
                })
            }
            Mode::PickServerForSnippet { .. }
            | Mode::PickHostForKey { .. }
            | Mode::PickHostForForward => {
                let hosts = self.host_rows(cx);
                let sections = if hosts.is_empty() {
                    vec![]
                } else {
                    vec![(SharedString::from(tr("Hosts")), 0)]
                };
                let items = hosts.into_iter().map(PaletteItem::Host).collect();
                (items, sections)
            }
            Mode::PickLeftSource { session_server_id } => {
                let items =
                    left_source_items(self.host_rows(cx), *session_server_id, &self.query(cx));
                let sections = if items.is_empty() {
                    vec![]
                } else {
                    let title = match session_server_id {
                        Some(_) => tr("Left pane"),
                        None => tr("This pane"),
                    };
                    vec![(SharedString::from(title), 0)]
                };
                (items, sections)
            }
        }
    }

    fn handle_close(&mut self, _: &Close, window: &mut Window, cx: &mut Context<Self>) {
        match self.mode {
            Mode::PickServerForSnippet {
                can_go_back: true, ..
            } => {
                self.mode = Mode::Main;
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
                self.select(0, cx);
            }
            Mode::Main
            | Mode::PickServerForSnippet { .. }
            | Mode::PickLeftSource { .. }
            | Mode::PickHostForKey { .. }
            | Mode::PickHostForForward => cx.emit(CommandPaletteEvent::Close),
        }
    }

    /// Move the selection and scroll the list so the row stays in view.
    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected_ix = ix;
        self.scroll_handle
            .scroll_to_item(list_child_index(ix, &self.shown_sections));
        cx.notify();
    }

    fn handle_up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_ix > 0 {
            self.select(self.selected_ix - 1, cx);
        }
    }

    fn handle_down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_ix + 1 < self.shown_count {
            self.select(self.selected_ix + 1, cx);
        }
    }

    fn handle_activate(&mut self, _: &Activate, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_index(self.selected_ix, window, cx);
    }

    /// Activate the row at `ix`. A click and Enter both come through here, so
    /// both act on the same full item.
    fn activate_index(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (items, _) = self.items(cx);
        let Some(item) = items.into_iter().nth(ix) else {
            return;
        };
        self.activate(item, window, cx);
    }

    fn activate(&mut self, item: PaletteItem, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.mode, item) {
            (Mode::Main, PaletteItem::Connect(row)) => {
                cx.emit(CommandPaletteEvent::QuickConnect(row.target));
            }
            (Mode::Main, PaletteItem::Host(h)) => {
                cx.emit(CommandPaletteEvent::OpenServer(h.id));
            }
            (Mode::Main, PaletteItem::Snippet(s)) => {
                if self.has_active_server {
                    cx.emit(CommandPaletteEvent::RunSnippet {
                        snippet_id: s.id,
                        server_id: None,
                    });
                } else {
                    self.mode = Mode::PickServerForSnippet {
                        snippet_id: s.id,
                        snippet_name: s.name,
                        can_go_back: true,
                    };
                    self.search
                        .update(cx, |st, cx| st.set_value("", window, cx));
                    self.select(0, cx);
                }
            }
            (Mode::Main, PaletteItem::Command(spec)) => {
                cx.emit(CommandPaletteEvent::RunCommand(spec.command));
            }
            (Mode::PickServerForSnippet { snippet_id, .. }, PaletteItem::Host(h)) => {
                cx.emit(CommandPaletteEvent::RunSnippet {
                    snippet_id: *snippet_id,
                    server_id: Some(h.id),
                });
            }
            (Mode::PickLeftSource { .. }, PaletteItem::ThisComputer) => {
                cx.emit(CommandPaletteEvent::LeftSourcePicked(None));
            }
            (Mode::PickLeftSource { .. }, PaletteItem::Host(h)) => {
                cx.emit(CommandPaletteEvent::LeftSourcePicked(Some(h.id)));
            }
            (Mode::PickHostForKey { .. }, PaletteItem::Host(h)) => {
                cx.emit(CommandPaletteEvent::HostPickedForKey(h.id));
            }
            (Mode::PickHostForForward, PaletteItem::Host(h)) => {
                cx.emit(CommandPaletteEvent::HostPickedForForward(h.id));
            }
            // Not listed in these modes; nothing to do if one gets here.
            (
                Mode::PickServerForSnippet { .. },
                PaletteItem::Snippet(_)
                | PaletteItem::Connect(_)
                | PaletteItem::Command(_)
                | PaletteItem::ThisComputer,
            )
            | (
                Mode::PickLeftSource { .. },
                PaletteItem::Snippet(_) | PaletteItem::Connect(_) | PaletteItem::Command(_),
            )
            | (
                Mode::PickHostForKey { .. } | Mode::PickHostForForward,
                PaletteItem::Snippet(_)
                | PaletteItem::Connect(_)
                | PaletteItem::Command(_)
                | PaletteItem::ThisComputer,
            )
            | (Mode::Main, PaletteItem::ThisComputer) => {}
        }
    }
}

impl EventEmitter<CommandPaletteEvent> for CommandPalette {}

impl Focusable for CommandPalette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = flint_theme::border();
        let text_muted = flint_theme::muted_gray();
        let scrim_bg = cx.theme().overlay;

        let (items, sections) = self.items(cx);
        let total = items.len();
        self.shown_count = total;
        self.shown_sections = sections.clone();
        let selected = self.selected_ix.min(total.saturating_sub(1));

        // Banner shown above the input in the picking modes.
        let banner_text: Option<(String, Option<&'static str>)> = match &self.mode {
            Mode::PickServerForSnippet {
                snippet_name,
                can_go_back,
                ..
            } => Some((
                trf!(
                    "Choose a host to run \u{201C}{name}\u{201D}",
                    name = snippet_name
                ),
                can_go_back.then(|| tr("esc to go back")),
            )),
            Mode::PickLeftSource { session_server_id } => {
                let text = match session_server_id {
                    Some(_) => tr("Choose what the left file pane shows"),
                    None => tr("Choose what this pane shows"),
                };
                Some((text.to_string(), None))
            }
            Mode::PickHostForKey { key_name } => Some((
                trf!(
                    "Choose a host to export \u{201C}{key_name}\u{201D} to",
                    key_name = key_name
                ),
                None,
            )),
            Mode::PickHostForForward => {
                Some((tr("Choose the host to forward ports of").to_string(), None))
            }
            Mode::Main => None,
        };
        let (enter_hint, escape_hint) = match self.mode {
            // With no session in front a snippet asks for a host first.
            Mode::Main
                if self.has_active_server
                    && matches!(items.get(selected), Some(PaletteItem::Snippet(_))) =>
            {
                (tr("run"), tr("close"))
            }
            Mode::Main => (tr("open"), tr("close")),
            Mode::PickServerForSnippet {
                can_go_back: true, ..
            } => (tr("choose"), tr("back")),
            Mode::PickServerForSnippet { .. }
            | Mode::PickLeftSource { .. }
            | Mode::PickHostForKey { .. }
            | Mode::PickHostForForward => (tr("choose"), tr("close")),
        };
        let banner: Option<AnyElement> = banner_text.map(|(text, escape_hint)| {
            h_flex()
                .items_center()
                .gap(rems_from_px(6.))
                .h(rems_from_px(32.))
                .px(rems_from_px(SIDE_INSET))
                .border_b_1()
                .border_color(border)
                .text_size(rems_from_px(12.))
                .text_color(text_muted)
                .child(div().child(text))
                .child(div().flex_1())
                .when_some(escape_hint, |el, hint| {
                    el.child(div().text_color(flint_theme::text_dim()).child(hint))
                })
                .into_any_element()
        });

        let mut body_rows: Vec<AnyElement> = Vec::new();
        let mut next_section = 0usize;
        for (ix, item) in items.into_iter().enumerate() {
            if next_section < sections.len() && sections[next_section].1 == ix {
                let label = sections[next_section].0.clone();
                body_rows.push(
                    div()
                        // A full list would squeeze it.
                        .flex_none()
                        .when(ix > 0, |el| el.mt(rems_from_px(6.)))
                        .h(rems_from_px(28.))
                        .flex()
                        .items_end()
                        .pb(rems_from_px(6.))
                        .px(rems_from_px(8.))
                        .text_size(rems_from_px(12.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(flint_theme::muted_gray())
                        .child(label)
                        .into_any_element(),
                );
                next_section += 1;
            }
            let is_selected = ix == selected;
            body_rows.push(render_palette_row(ix, item, is_selected, cx));
        }

        let empty = body_rows.is_empty();
        let body: AnyElement = if empty {
            let q = self.search.read(cx).value().to_string();
            div()
                .h(rems_from_px(44.))
                .flex()
                .items_center()
                .px(rems_from_px(SIDE_INSET))
                .text_size(rems_from_px(13.))
                .text_color(flint_theme::text_dim())
                .child(if q.is_empty() {
                    tr("No saved hosts").to_string()
                } else {
                    trf!("No matches for \u{201C}{query}\u{201D}", query = q)
                })
                .into_any_element()
        } else {
            div()
                .id("palette-list")
                .track_scroll(&self.scroll_handle)
                .overflow_y_scroll()
                .max_h(rems_from_px(380.))
                .py(rems_from_px(6.))
                .px(rems_from_px(8.))
                .flex()
                .flex_col()
                .gap(rems_from_px(flint_theme::row_gap()))
                .children(body_rows)
                .into_any_element()
        };

        div()
            .key_context("CommandPalette")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_close))
            .on_action(cx.listener(Self::handle_up))
            .on_action(cx.listener(Self::handle_down))
            .on_action(cx.listener(Self::handle_activate))
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(scrim_bg)
            .flex()
            .justify_center()
            .items_start()
            .pt(window_chrome::TITLE_BAR_HEIGHT + rems_from_px(8.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(CommandPaletteEvent::Close)),
            )
            .child(
                float_chrome(v_flex())
                    .w(rems_from_px(PANEL_WIDTH))
                    .max_w(relative(0.9))
                    .overflow_hidden()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(banner)
                    .child(
                        h_flex()
                            .items_center()
                            .h(rems_from_px(44.))
                            .gap(rems_from_px(10.))
                            .px(rems_from_px(SIDE_INSET))
                            .border_b_1()
                            .border_color(border)
                            .child(
                                Icon::new(IconName::Search)
                                    .size(rems_from_px(15.))
                                    .text_color(flint_theme::text_dim()),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.search)
                                        .appearance(false)
                                        .px_0()
                                        .text_size(rems_from_px(15.)),
                                ),
                            )
                            .child(key_cap("esc"))
                            // Input paints typed text in the inherited colour; the
                            // placeholder uses muted_foreground.
                            .text_color(flint_theme::text()),
                    )
                    .child(body)
                    .child(footer_hints(enter_hint, escape_hint)),
            )
    }
}

pub(crate) fn local_user_name() -> Option<String> {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|name| !name.is_empty())
}

/// Fill in the user of a typed address. `ssh name` with no user means the
/// saved host of that name if there is one, else the local user, like ssh.
pub(crate) fn connect_row_for(
    mut target: SshTarget,
    entries: &[ServerEntrySummary],
    local_user: Option<String>,
) -> Option<ConnectRow> {
    if let Some(user) = &target.user {
        let is_saved =
            find_saved_host(entries, user, &target.host, target.port.unwrap_or(22)).is_some();
        return Some(ConnectRow {
            target,
            is_saved,
            is_user_guessed: false,
        });
    }
    if let Some(saved) = find_saved_host_by_name(entries, None, &target.host, target.port) {
        target.user = Some(saved.username.clone());
        target.host = saved.host.clone();
        target.port = Some(saved.port);
        return Some(ConnectRow {
            target,
            is_saved: true,
            is_user_guessed: false,
        });
    }
    let user = local_user?;
    let is_saved =
        find_saved_host(entries, &user, &target.host, target.port.unwrap_or(22)).is_some();
    target.user = Some(user);
    Some(ConnectRow {
        target,
        is_saved,
        is_user_guessed: !is_saved,
    })
}

/// What the Connect row says next to the address: the jump host and any
/// option that is not applied, so nothing is dropped without a word.
fn connect_row_note(row: &ConnectRow) -> String {
    if row.is_saved {
        return tr("already saved").to_string();
    }
    let mut notes: Vec<String> = Vec::new();
    if let Some(jump) = &row.target.jump {
        notes.push(trf!("via {jump}", jump = jump));
    }
    if !row.target.ignored_options.is_empty() {
        notes.push(trf!(
            "ignores {options}",
            options = row.target.ignored_options.join(" ")
        ));
    }
    notes.push(tr("saves the host, signs in with the SSH agent").to_string());
    notes.join(" \u{00B7} ")
}

/// Hosts opened lately, then the rest by name.
fn recent_first(entry: &ServerEntrySummary) -> (std::cmp::Reverse<Option<i64>>, String) {
    let name = if entry.label.is_empty() {
        &entry.host
    } else {
        &entry.label
    };
    (
        std::cmp::Reverse(entry.last_opened_at),
        crate::ui::servers_view::natural_key(name),
    )
}

/// Shared with the hosts list, so both find the same hosts. Every word of the
/// lowercased `query` must be there, in any order.
pub(crate) fn host_matches(entry: &ServerEntrySummary, query: &str) -> bool {
    let hay = format!(
        "{} {} {} {} {} {}",
        entry.label,
        entry.host,
        entry.username,
        entry.port,
        entry.group_name.as_deref().unwrap_or_default(),
        entry.tag_names.join(" "),
    )
    .to_lowercase();
    query.split_whitespace().all(|word| hay.contains(word))
}

/// Commands whose label or keywords contain every word of the lowercased
/// query. Word by word, so "theme dark" finds "Theme: Dark" despite the colon.
fn matching_commands(query: &str, front: PaletteFront) -> Vec<&'static CommandSpec> {
    COMMANDS
        .iter()
        .filter(|spec| front.has_session || !spec.needs_session)
        .filter(|spec| match spec.command {
            PaletteCommand::JoinTerminals | PaletteCommand::SwapPanes => {
                front.is_split && !front.is_grid
            }
            PaletteCommand::ShowTool(tool) => {
                !front.is_grid && front.programs.tools().contains(&tool)
            }
            PaletteCommand::ToggleGrid => front.is_grid || front.has_several_terminals,
            // They change how a session looks, and the grid shows none.
            PaletteCommand::SplitTerminal
            | PaletteCommand::LocalTerminalBeside
            | PaletteCommand::ToggleSftpPane
            | PaletteCommand::ToggleServerPanel
            | PaletteCommand::FocusFiles
            | PaletteCommand::GoToTerminalFolder
            | PaletteCommand::ChooseLeftSource => !front.is_grid,
            _ => true,
        })
        .filter(|spec| is_named(spec, tr(spec.label), query))
        .collect()
}

/// `shown` is the label in the language of the interface; the English one is found too.
fn is_named(spec: &CommandSpec, shown: &str, query: &str) -> bool {
    let hay = format!("{shown} {} {}", spec.label, spec.keywords).to_lowercase();
    query.split_whitespace().all(|word| hay.contains(word))
}

const THIS_COMPUTER_LABEL: &str = key!("This computer");

/// The rows of the left-source picker: this computer first, then every host
/// but the session's own, which is already in the right pane. `hosts` is
/// already filtered by the lowercased `query`.
fn left_source_items(
    hosts: Vec<HostRow>,
    session_server_id: Option<Uuid>,
    query: &str,
) -> Vec<PaletteItem> {
    let hay = format!("this computer local {}", tr(THIS_COMPUTER_LABEL)).to_lowercase();
    let is_local_matching = query.split_whitespace().all(|word| hay.contains(word));
    is_local_matching
        .then_some(PaletteItem::ThisComputer)
        .into_iter()
        .chain(
            hosts
                .into_iter()
                .filter(|host| Some(host.id) != session_server_id)
                .map(PaletteItem::Host),
        )
        .collect()
}

/// Position of a row among the list's children. Section headers are children
/// of the same list, so every header up to the row shifts it by one.
fn list_child_index(selected_ix: usize, sections: &[(SharedString, usize)]) -> usize {
    if selected_ix == 0 {
        // Scroll to the first header, not past it.
        return 0;
    }
    let headers_before = sections
        .iter()
        .filter(|(_, start)| *start <= selected_ix)
        .count();
    selected_ix + headers_before
}

fn command_icon(command: PaletteCommand) -> Icon {
    let name = match command {
        PaletteCommand::NewHost => IconName::Plus,
        PaletteCommand::OpenSettings => IconName::Settings,
        PaletteCommand::SetTheme(_) => IconName::Palette,
        PaletteCommand::ToggleSidebar => return Icon::empty().path("icons/panel-left.svg"),
        PaletteCommand::ToggleServerPanel | PaletteCommand::ShowTool(_) => {
            return Icon::empty().path("icons/panel-right.svg")
        }
        PaletteCommand::LockVault => return Icon::empty().path("icons/lock.svg"),
        PaletteCommand::ToggleGrid => return Icon::empty().path("icons/layout-grid.svg"),
        PaletteCommand::ShowFiles => return Icon::empty().path("icons/arrow-left-right.svg"),
        PaletteCommand::CloseSession => IconName::Close,
        PaletteCommand::NewTerminal
        | PaletteCommand::OpenLocalTerminal
        | PaletteCommand::LocalTerminalBeside => IconName::SquareTerminal,
        PaletteCommand::SplitTerminal
        | PaletteCommand::JoinTerminals
        | PaletteCommand::SwapPanes => return Icon::empty().path("icons/panel-right.svg"),
        PaletteCommand::ToggleSftpPane
        | PaletteCommand::FocusFiles
        | PaletteCommand::GoToTerminalFolder
        | PaletteCommand::ChooseLeftSource => IconName::FolderOpen,
        PaletteCommand::ReconnectSession | PaletteCommand::ReopenClosedTab => {
            return Icon::empty().path("icons/rotate-cw.svg")
        }
        PaletteCommand::SetUpCommandMarks => return Icon::empty().path("icons/circle-check.svg"),
        PaletteCommand::ImportHosts => return Icon::empty().path("icons/download.svg"),
    };
    Icon::new(name)
}

fn snippet_row(s: Snippet) -> SnippetRow {
    SnippetRow {
        id: s.id,
        name: s.name,
        description: s.description,
    }
}

/// The rows in view order, and where each section starts. Hosts stand above every snippet: Enter
/// on a list just opened must not run a command.
fn in_sections(rows: MainRows) -> (Vec<PaletteItem>, Vec<(SharedString, usize)>) {
    let (connect_first, connect_last): (Vec<ConnectRow>, Vec<ConnectRow>) = rows
        .connect
        .into_iter()
        .partition(|row| !row.is_user_guessed);
    let connect = |rows: Vec<ConnectRow>| rows.into_iter().map(PaletteItem::Connect).collect();
    let snippets = |rows: Vec<SnippetRow>| rows.into_iter().map(PaletteItem::Snippet).collect();
    let ordered: [(&str, Vec<PaletteItem>); 7] = [
        (tr("Connect"), connect(connect_first)),
        (
            tr("Hosts"),
            rows.hosts.into_iter().map(PaletteItem::Host).collect(),
        ),
        (tr("This host"), snippets(rows.host_snippets)),
        (tr("Recent"), snippets(rows.recent)),
        (tr("Snippets"), snippets(rows.others)),
        (
            tr("Commands"),
            rows.commands
                .into_iter()
                .map(PaletteItem::Command)
                .collect(),
        ),
        (tr("Connect"), connect(connect_last)),
    ];
    let mut items = Vec::new();
    let mut sections = Vec::new();
    for (label, rows) in ordered {
        if !rows.is_empty() {
            sections.push((SharedString::from(label), items.len()));
            items.extend(rows);
        }
    }
    (items, sections)
}

/// Sort key ordering snippets by usefulness: run-on-active-server first (most
/// recent first), then run-on-any-server, then never-run by last-edited time.
/// Smaller sorts earlier, so recency is stored negated.
fn snippet_rank(s: &Snippet, active: Option<Uuid>) -> (u8, i64) {
    if let Some(srv) = active {
        if let Some(u) = s.usages.iter().find(|u| u.server_id == srv) {
            return (0, -u.at);
        }
    }
    if let Some(max_at) = s.usages.iter().map(|u| u.at).max() {
        return (1, -max_at);
    }
    (2, -s.updated_at)
}

const PANEL_WIDTH: f32 = 640.;
/// The search row, banner and footer start their content here.
const SIDE_INSET: f32 = 16.;
const ROW_HEIGHT: f32 = 34.;

/// Every row's leading slot is this wide, so host tiles and bare icons line
/// up in one column.
const LEAD_SIZE: f32 = 24.;

fn render_palette_row(
    ix: usize,
    item: PaletteItem,
    is_selected: bool,
    cx: &mut Context<CommandPalette>,
) -> AnyElement {
    let row = h_flex()
        .id(("palette-row", ix))
        .flex_none()
        .h(rems_from_px(ROW_HEIGHT))
        .items_center()
        .gap(rems_from_px(10.))
        .px(rems_from_px(8.))
        .rounded(rems_from_px(flint_theme::row_radius()))
        .cursor_pointer()
        .map(|el| {
            if is_selected {
                el.bg(flint_theme::row_selected())
                    .hover(|s| s.bg(flint_theme::row_selected_hover()))
            } else {
                el.hover(|s| s.bg(flint_theme::row_hover()))
            }
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.selected_ix = ix;
                cx.notify();
            }),
        )
        .on_click(cx.listener(move |this, _, window, cx| this.activate_index(ix, window, cx)));

    let (lead, title, note, is_note_mono, shortcut): (
        AnyElement,
        SharedString,
        SharedString,
        bool,
        Option<SharedString>,
    ) = match item {
        PaletteItem::Connect(connect) => (
            lead_icon(Icon::new(IconName::ArrowRight), flint_theme::text_dim()),
            trf!("Connect to {address}", address = connect.target.address()).into(),
            connect_row_note(&connect).into(),
            false,
            None,
        ),
        PaletteItem::Host(h) => (
            host_icon(
                h.os.as_deref(),
                h.is_connected,
                flint_theme::pop_surface(),
                LEAD_SIZE,
            ),
            h.label.into(),
            h.sub.into(),
            true,
            None,
        ),
        PaletteItem::Snippet(s) => (
            lead_icon(Icon::new(IconName::SquareTerminal), flint_theme::cyan()),
            s.name.into(),
            s.description.unwrap_or_default().into(),
            false,
            None,
        ),
        PaletteItem::ThisComputer => (
            lead_icon(
                Icon::empty().path(file_pane::source_icon(PaneKind::Local)),
                flint_theme::text_dim(),
            ),
            tr(THIS_COMPUTER_LABEL).into(),
            tr("local files").into(),
            false,
            None,
        ),
        PaletteItem::Command(spec) => {
            let is_current_theme =
                spec.command == PaletteCommand::SetTheme(cx.global::<Preferences>().theme);
            let note = if is_current_theme {
                tr("current")
            } else {
                tr(spec.note)
            };
            (
                lead_icon(command_icon(spec.command), flint_theme::text_dim()),
                tr(spec.label).into(),
                note.into(),
                false,
                spec.shortcut.and_then(|id| keymap::label(id, cx)),
            )
        }
    };

    row.child(lead)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_baseline()
                .gap(rems_from_px(10.))
                .child(
                    div()
                        .min_w_0()
                        .max_w(gpui::relative(0.6))
                        .text_size(rems_from_px(13.))
                        .text_color(flint_theme::text())
                        .truncate()
                        .child(title),
                )
                .when(!note.is_empty(), |el| {
                    el.child(
                        div()
                            .min_w_0()
                            .text_size(rems_from_px(12.))
                            .text_color(flint_theme::text_dim())
                            .font_weight(gpui::FontWeight::NORMAL)
                            .when(is_note_mono, |el| el.font_family(flint_theme::mono_font()))
                            .truncate()
                            .child(note),
                    )
                }),
        )
        // What Enter does is shown on the row it would act on.
        .when(is_selected && shortcut.is_none(), |el| {
            el.child(key_cap("\u{21B5}"))
        })
        .when_some(shortcut, |el, shortcut| el.child(key_cap(shortcut)))
        .into_any_element()
}

/// The keys the palette answers to, as one quiet line under the list.
fn footer_hints(enter: &'static str, escape: &'static str) -> impl IntoElement {
    let hint = |keys: &'static str, label: &'static str| {
        h_flex()
            .gap(rems_from_px(5.))
            .items_center()
            .child(key_cap(keys))
            .child(label)
    };
    h_flex()
        .h(rems_from_px(32.))
        .px(rems_from_px(SIDE_INSET))
        .gap(rems_from_px(14.))
        .items_center()
        .border_t_1()
        .border_color(flint_theme::border())
        .text_size(rems_from_px(11.))
        .text_color(flint_theme::text_dim())
        .child(hint("\u{2191}\u{2193}", tr("navigate")))
        .child(hint("\u{21B5}", enter))
        .child(hint("esc", escape))
}

/// A bare icon centred in the leading slot.
fn lead_icon(icon: Icon, color: gpui::Hsla) -> AnyElement {
    div()
        .flex_none()
        .size(rems_from_px(LEAD_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .child(icon.size(rems_from_px(15.)).text_color(color))
        .into_any_element()
}

/// A key or a chord, drawn as a small key cap.
fn key_cap(keys: impl Into<SharedString>) -> impl IntoElement {
    div()
        .flex_none()
        .h(rems_from_px(18.))
        .min_w(rems_from_px(18.))
        .px(rems_from_px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(flint_theme::control_radius() - 2.))
        .border_1()
        .border_color(flint_theme::border())
        .font_family(flint_theme::ui_font())
        .font_weight(gpui::FontWeight::NORMAL)
        .text_size(rems_from_px(11.))
        .line_height(rems_from_px(11.))
        .text_color(flint_theme::text_dim())
        .child(keys.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(input: &str, is_saved: bool) -> ConnectRow {
        ConnectRow {
            target: parse_ssh_target(input).unwrap(),
            is_saved,
            is_user_guessed: false,
        }
    }

    fn saved(label: &str, user: &str, host: &str, port: u16) -> ServerEntrySummary {
        ServerEntrySummary {
            id: Uuid::new_v4(),
            label: label.to_string(),
            host: host.to_string(),
            port,
            username: user.to_string(),
            os: None,
            last_opened_at: None,
            group_name: None,
            tag_names: Vec::new(),
            team_name: None,
            proxy: crate::vault::ProxyChoice::Default,
        }
    }

    fn row_for(input: &str, entries: &[ServerEntrySummary]) -> ConnectRow {
        connect_row_for(
            parse_ssh_target(input).unwrap(),
            entries,
            Some("me".to_string()),
        )
        .unwrap()
    }

    #[test]
    fn a_command_is_found_by_its_name_in_both_languages() {
        let settings = COMMANDS
            .iter()
            .find(|spec| spec.command == PaletteCommand::OpenSettings)
            .unwrap();
        for query in ["настр", "settings", "preferences"] {
            assert!(is_named(settings, "Настройки", query), "{query}");
        }
        assert!(!is_named(settings, "Настройки", "хост"));
    }

    #[test]
    fn a_typed_user_is_kept_and_is_not_a_guess() {
        let entries = vec![saved("prod", "deploy", "10.0.0.5", 22)];
        let new = row_for("Root@10.0.0.5", &entries);
        assert_eq!(new.target.user.as_deref(), Some("Root"));
        assert!(!new.is_saved && !new.is_user_guessed);
        let known = row_for("deploy@10.0.0.5", &entries);
        assert!(known.is_saved && !known.is_user_guessed);
    }

    #[test]
    fn a_bare_name_opens_the_saved_host_of_that_name() {
        let entries = vec![saved("prod", "deploy", "10.0.0.5", 2222)];
        let known = row_for("ssh prod", &entries);
        assert_eq!(known.target.address(), "deploy@10.0.0.5:2222");
        assert!(known.is_saved && !known.is_user_guessed);
    }

    #[test]
    fn a_bare_unknown_name_falls_back_to_the_local_user_as_a_guess() {
        let guess = row_for("ssh restart", &[]);
        assert_eq!(guess.target.address(), "me@restart:22");
        assert!(guess.is_user_guessed);
        let target = parse_ssh_target("ssh restart").unwrap();
        assert!(connect_row_for(target, &[], None).is_none());
    }

    #[test]
    fn every_shortcut_is_a_keymap_command() {
        for spec in &COMMANDS {
            if let Some(id) = spec.shortcut {
                assert!(keymap::command(id).is_some(), "{id}");
            }
        }
    }

    fn command_labels(query: &str, has_session_tab: bool) -> Vec<&'static str> {
        let front = PaletteFront {
            has_session: has_session_tab,
            ..PaletteFront::default()
        };
        matching_commands(query, front)
            .iter()
            .map(|spec| spec.label)
            .collect()
    }

    #[test]
    fn commands_match_by_label_or_keyword() {
        assert_eq!(command_labels("settings", false), ["Settings"]);
        assert_eq!(command_labels("preferences", false), ["Settings"]);
        assert_eq!(command_labels("new host", false), ["New host"]);
        assert_eq!(command_labels("import", false), ["Import hosts"]);
        assert_eq!(command_labels("sidebar", false), ["Show or hide sidebar"]);
        assert_eq!(
            command_labels("theme", false),
            ["Theme: Dark", "Theme: Light", "Theme: System"]
        );
        assert_eq!(command_labels("light", false), ["Theme: Light"]);
        assert_eq!(command_labels("theme dark", false), ["Theme: Dark"]);
        assert_eq!(command_labels("dark theme", false), ["Theme: Dark"]);
        assert!(command_labels("theme host", false).is_empty());
        assert!(command_labels("no such thing", true).is_empty());
    }

    #[test]
    fn the_lock_command_is_found_by_its_own_words_only() {
        for query in ["lock", "vault", "lock vault", "vault lock"] {
            assert_eq!(command_labels(query, false), ["Lock vault"], "{query:?}");
        }
        for query in ["prod", "unlock"] {
            assert!(command_labels(query, false).is_empty(), "{query:?}");
        }
    }

    #[test]
    fn session_commands_need_a_session_tab() {
        assert!(command_labels("session", false).is_empty());
        assert_eq!(
            command_labels("session", true),
            ["Close session", "Reconnect session"]
        );
        // A local terminal needs no session: it is one.
        assert_eq!(command_labels("terminal", false), ["Local terminal"]);
        assert_eq!(
            command_labels("terminal", true),
            [
                "Local terminal",
                "New terminal",
                "Split terminal",
                "Local terminal beside",
                "Show or hide files",
                "Go to the terminal's folder"
            ]
        );
        assert_eq!(
            command_labels("sftp", true),
            ["SFTP", "Show or hide files", "Focus files"]
        );
        assert_eq!(command_labels("", false).len(), 11);
        // Not the grid, not the join and the swap, and none of the host's tools.
        assert_eq!(command_labels("", true).len(), COMMANDS.len() - 8);
    }

    #[test]
    fn the_tools_the_host_has_are_found() {
        let front = PaletteFront {
            has_session: true,
            programs: crate::host_tools::parse_programs("docker\nsystemd\nss\n"),
            ..PaletteFront::default()
        };
        let found = |query, front| -> Vec<&str> {
            let specs = matching_commands(query, front);
            specs.iter().map(|spec| spec.label).collect()
        };
        assert_eq!(found("docker", front), ["Containers"]);
        assert_eq!(found("systemd", front), ["Services"]);
        assert_eq!(found("ports", front), ["Open ports"]);
        assert!(found("tmux", front).is_empty());
        let grid = PaletteFront {
            is_grid: true,
            ..front
        };
        assert!(found("docker", grid).is_empty());
    }

    #[test]
    fn the_grid_hides_what_only_a_session_on_screen_can_do() {
        let labels = |front| -> Vec<&str> {
            let specs = matching_commands("", front);
            specs.iter().map(|spec| spec.label).collect()
        };
        let session = PaletteFront {
            has_session: true,
            is_split: true,
            has_several_terminals: true,
            ..PaletteFront::default()
        };
        let grid = PaletteFront {
            is_grid: true,
            ..session
        };
        let hidden: Vec<&str> = labels(session)
            .into_iter()
            .filter(|label| !labels(grid).contains(label))
            .collect();
        assert_eq!(
            hidden,
            [
                "Split terminal",
                "Local terminal beside",
                "Join terminals",
                "Swap panes",
                "Show or hide files",
                "Show or hide server panel",
                "Focus files",
                "Go to the terminal's folder",
                "Left pane: choose source\u{2026}",
            ]
        );
        // The last tile may be the only terminal: the way out stays.
        let last = PaletteFront {
            has_several_terminals: false,
            ..grid
        };
        assert!(labels(last).contains(&"Show or leave terminal grid"));
        assert!(!labels(PaletteFront::default()).contains(&"Show or leave terminal grid"));
    }

    #[test]
    fn join_and_swap_are_listed_only_while_split() {
        let labels = |is_split| -> Vec<&str> {
            let front = PaletteFront {
                has_session: true,
                is_split,
                ..PaletteFront::default()
            };
            matching_commands("pane", front)
                .iter()
                .map(|spec| spec.label)
                .collect()
        };
        let mut split_only = labels(true);
        split_only.retain(|label| !labels(false).contains(label));
        assert_eq!(split_only, ["Join terminals", "Swap panes"]);
    }

    fn host_row(label: &str) -> HostRow {
        HostRow {
            id: Uuid::new_v4(),
            label: label.to_string(),
            sub: String::new(),
            os: None,
            is_connected: false,
        }
    }

    fn item_labels(items: &[PaletteItem]) -> Vec<&str> {
        items
            .iter()
            .map(|item| match item {
                PaletteItem::ThisComputer => THIS_COMPUTER_LABEL,
                PaletteItem::Host(host) => host.label.as_str(),
                _ => "unexpected",
            })
            .collect()
    }

    #[test]
    fn hosts_stand_above_every_snippet() {
        let snippet = |name: &str| SnippetRow {
            id: Uuid::new_v4(),
            name: name.to_string(),
            description: None,
        };
        let starts = |input: &str, is_guess, hosts| {
            let mut connect = row(input, false);
            connect.is_user_guessed = is_guess;
            let (items, sections) = in_sections(MainRows {
                connect: Some(connect),
                hosts,
                host_snippets: vec![snippet("own")],
                recent: vec![snippet("last"), snippet("older")],
                others: vec![snippet("other")],
                commands: matching_commands("settings", PaletteFront::default()),
            });
            assert_eq!(items.len(), sections.last().unwrap().1 + 1);
            let labels = sections.into_iter();
            labels
                .map(|(label, start)| (label.to_string(), start))
                .collect::<Vec<_>>()
        };
        let expected = |sections: &[(&str, usize)]| {
            let owned = sections.iter();
            owned
                .map(|(label, start)| (label.to_string(), *start))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            starts("me@web", false, vec![host_row("web"), host_row("db")]),
            expected(&[
                ("Connect", 0),
                ("Hosts", 1),
                ("This host", 3),
                ("Recent", 4),
                ("Snippets", 6),
                ("Commands", 7),
            ])
        );
        // A guess goes last, and with no host found a snippet is first.
        assert_eq!(
            starts("me@web", true, Vec::new()),
            expected(&[
                ("This host", 0),
                ("Recent", 1),
                ("Snippets", 3),
                ("Commands", 4),
                ("Connect", 5),
            ])
        );
    }

    #[test]
    fn left_source_picker_lists_this_computer_first_and_not_the_own_host() {
        let own = host_row("web-01");
        let own_id = Some(own.id);
        let items = left_source_items(vec![own, host_row("web-02"), host_row("db")], own_id, "");
        assert_eq!(item_labels(&items), ["This computer", "web-02", "db"]);
    }

    #[test]
    fn left_source_picker_filters_this_computer_by_the_query() {
        let own_id = Some(Uuid::new_v4());
        // `hosts` arrives already filtered by the query.
        let items = left_source_items(vec![host_row("web-02")], own_id, "web");
        assert_eq!(item_labels(&items), ["web-02"]);
        for query in ["local", "this", "comp", "this computer"] {
            let items = left_source_items(Vec::new(), own_id, query);
            assert_eq!(item_labels(&items), ["This computer"], "{query:?}");
        }
    }

    #[test]
    fn the_left_source_command_needs_a_session_tab() {
        assert!(command_labels("left pane", false).is_empty());
        assert_eq!(
            command_labels("left pane", true),
            ["Left pane: choose source\u{2026}"]
        );
        assert_eq!(
            command_labels("another server", true),
            ["Left pane: choose source\u{2026}"]
        );
    }

    #[test]
    fn hosts_match_by_folder_and_tag() {
        let mut entry = saved("db", "deploy", "10.0.0.5", 22);
        entry.group_name = Some("Clients / Acme".to_string());
        entry.tag_names = vec!["Production".to_string()];
        assert!(host_matches(&entry, "acme"));
        assert!(host_matches(&entry, "prod"));
        assert!(host_matches(&entry, "10.0.0"));
        assert!(host_matches(&entry, ""));
        assert!(!host_matches(&entry, "staging"));
    }

    #[test]
    fn hosts_match_word_by_word() {
        let entry = saved("web-prod", "deploy", "10.0.0.5", 22);
        assert!(host_matches(&entry, "prod web"));
        assert!(host_matches(&entry, "web  deploy"));
        assert!(!host_matches(&entry, "prod db"));
    }

    #[test]
    fn recent_hosts_come_first_and_the_rest_by_name() {
        let mut hosts = ["web-10", "web-2", "old", "new"].map(|name| saved(name, "me", name, 22));
        hosts[2].last_opened_at = Some(1);
        hosts[3].last_opened_at = Some(2);
        hosts.sort_by_cached_key(recent_first);
        assert_eq!(
            hosts.map(|host| host.label),
            ["new", "old", "web-2", "web-10"]
        );
    }

    #[test]
    fn list_child_index_counts_the_headers_above_the_row() {
        let sections = vec![
            (SharedString::from("Hosts"), 0),
            (SharedString::from("Commands"), 3),
        ];
        assert_eq!(list_child_index(0, &sections), 0);
        assert_eq!(list_child_index(1, &sections), 2);
        assert_eq!(list_child_index(2, &sections), 3);
        assert_eq!(list_child_index(3, &sections), 5);
        assert_eq!(list_child_index(4, &sections), 6);
    }

    #[test]
    fn connect_note_says_what_enter_will_do() {
        assert_eq!(
            connect_row_note(&row("deploy@web", false)),
            "saves the host, signs in with the SSH agent",
        );
        assert_eq!(connect_row_note(&row("deploy@web", true)), "already saved");
    }

    #[test]
    fn connect_note_names_the_jump_host_and_ignored_options() {
        assert_eq!(
            connect_row_note(&row("ssh -i key -J bastion deploy@web", false)),
            "via bastion \u{00B7} ignores -i \u{00B7} saves the host, signs in with the SSH agent",
        );
    }
}
