//! App preferences that must be readable before the vault is unlocked.
//!
//! Lives next to `file_associations.json` so the app keeps one config folder.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::i18n::Language;
use crate::i18n::{tr, tr_in};
use crate::key;
use crate::window_placement::WindowPlacement;
use flint_core::highlight::{HighlightRule, MAX_RULES};
use flint_core::vault::SidebarLayout;
use serde::{Deserialize, Serialize};

/// Terminal font size in pixels, and the bounds zooming clamps to. The
/// default matches the file pane (12px) so both panes read at one size.
pub const DEFAULT_TERMINAL_FONT_SIZE: f32 = 12.0;
pub const MIN_TERMINAL_FONT_SIZE: f32 = 6.0;
pub const MAX_TERMINAL_FONT_SIZE: f32 = 40.0;

/// Interface font size in pixels: the base text size at 100% interface size.
pub const DEFAULT_UI_FONT_SIZE: f32 = 14.0;
pub const MIN_UI_FONT_SIZE: f32 = 11.0;
pub const MAX_UI_FONT_SIZE: f32 = 20.0;

/// Side panel widths at 100% interface size, and the bounds a drag clamps to.
/// The sidebar's default width comes from the theme.
// The footer needs it: the account name and two icon buttons.
pub const MIN_SIDEBAR_WIDTH: f32 = 190.;
const MAX_SIDEBAR_WIDTH: f32 = 480.;
pub const MIN_SERVER_PANEL_WIDTH: f32 = 260.;
const MAX_SERVER_PANEL_WIDTH: f32 = 640.;

/// How long a value must stay unchanged before it is written to disk.
/// Holding the zoom shortcut or dragging an edge changes it many times a second.
const SAVE_DELAY: Duration = Duration::from_millis(400);
static SAVE_CHANGE: AtomicU64 = AtomicU64::new(0);
static IS_SAVE_PENDING: AtomicBool = AtomicBool::new(false);

/// Most hosts have vim. Minimal images often have only vi, which is a preset
/// in the settings.
pub const DEFAULT_EDITOR_COMMAND: &str = "vim";

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    /// Follow the OS appearance and keep following it as it changes.
    System,
}

impl ThemePreference {
    pub fn label(self) -> &'static str {
        match self {
            ThemePreference::Dark => tr("Dark"),
            ThemePreference::Light => tr("Light"),
            ThemePreference::System => tr("Match system"),
        }
    }
}

/// The Dock icon. Auto shows Light in light mode and Graphite in dark mode.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppIcon {
    #[default]
    Auto,
    Graphite,
    Night,
    Light,
}

impl AppIcon {
    pub fn label(self) -> &'static str {
        match self {
            AppIcon::Auto => tr("Auto"),
            AppIcon::Graphite => tr("Graphite"),
            AppIcon::Night => tr("Night"),
            AppIcon::Light => tr("Light"),
        }
    }
}

/// How long an unlock is kept across restarts without asking again.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RememberUnlock {
    #[default]
    Never,
    Day,
    Week,
}

impl RememberUnlock {
    pub const ALL: [RememberUnlock; 3] = [Self::Never, Self::Day, Self::Week];

    pub fn label(self) -> &'static str {
        match self {
            Self::Never => tr_in("unlock", "Off"),
            Self::Day => tr("For 1 day"),
            Self::Week => tr("For 7 days"),
        }
    }

    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Never => None,
            Self::Day => Some(Duration::from_secs(24 * 60 * 60)),
            Self::Week => Some(Duration::from_secs(7 * 24 * 60 * 60)),
        }
    }
}

/// How long the vault stays open without a key press or a mouse move.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockAfter {
    #[default]
    Never,
    FiveMinutes,
    FifteenMinutes,
    OneHour,
}

impl LockAfter {
    pub const ALL: [LockAfter; 4] = [
        Self::Never,
        Self::FiveMinutes,
        Self::FifteenMinutes,
        Self::OneHour,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Never => tr("Never"),
            Self::FiveMinutes => tr("5 min"),
            Self::FifteenMinutes => tr("15 min"),
            Self::OneHour => tr("60 min"),
        }
    }

    pub fn duration(self) -> Option<Duration> {
        let minutes = match self {
            Self::Never => return None,
            Self::FiveMinutes => 5,
            Self::FifteenMinutes => 15,
            Self::OneHour => 60,
        };
        Some(Duration::from_secs(minutes * 60))
    }
}

/// The terminal font when `terminal_font_family` is not set: the fixed list
/// earlier builds offered.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalFont {
    /// Bundled with the app, so it is always there.
    #[default]
    CascadiaCode,
    Menlo,
    Monaco,
    JetBrainsMono,
    FiraCode,
    SourceCodePro,
    Hack,
    Consolas,
    DejaVuSansMono,
    UbuntuMono,
    LiberationMono,
}

impl TerminalFont {
    /// The family name the system knows the font by. Also the label.
    pub fn family(self) -> &'static str {
        match self {
            TerminalFont::CascadiaCode => "Cascadia Code",
            TerminalFont::Menlo => "Menlo",
            TerminalFont::Monaco => "Monaco",
            TerminalFont::JetBrainsMono => "JetBrains Mono",
            TerminalFont::FiraCode => "Fira Code",
            TerminalFont::SourceCodePro => "Source Code Pro",
            TerminalFont::Hack => "Hack",
            TerminalFont::Consolas => "Consolas",
            TerminalFont::DejaVuSansMono => "DejaVu Sans Mono",
            TerminalFont::UbuntuMono => "Ubuntu Mono",
            TerminalFont::LiberationMono => "Liberation Mono",
        }
    }
}

/// The cursor shape when the app running in the terminal does not ask for one.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalCursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

impl TerminalCursorShape {
    pub const ALL: [TerminalCursorShape; 3] = [Self::Block, Self::Bar, Self::Underline];

    pub fn label(self) -> &'static str {
        match self {
            Self::Block => tr("Block"),
            Self::Bar => tr("Bar"),
            Self::Underline => tr("Underline"),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalBell {
    /// The bell is ignored.
    #[default]
    Off,
    /// A short flash on the terminal, and a dot on its tab when it is in the background.
    Visual,
}

pub const TERMINAL_LINE_HEIGHTS: [f32; 7] = [1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.6];
const DEFAULT_TERMINAL_LINE_HEIGHT: f32 = 1.3;
pub const TERMINAL_SCROLLBACK_LINES: [usize; 4] = [1_000, 10_000, 50_000, 100_000];
const DEFAULT_TERMINAL_SCROLLBACK_LINES: usize = 10_000;
pub const TERMINAL_PADDINGS: [f32; 6] = [0., 4., 8., 12., 16., 24.];
const DEFAULT_TERMINAL_PADDING: f32 = 12.;
/// 0 turns keepalive off.
pub const TERMINAL_KEEPALIVE_SECS: [u64; 5] = [0, 10, 20, 30, 60];
const DEFAULT_TERMINAL_KEEPALIVE_SECS: u64 = 20;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalScheme {
    /// Andromeda in the dark app theme, GitHub Light in the light one.
    #[default]
    FollowTheme,
    Andromeda,
    GithubLight,
    Dracula,
    CatppuccinMocha,
    SolarizedDark,
    GruvboxDark,
    TokyoNight,
}

impl TerminalScheme {
    pub const ALL: [TerminalScheme; 8] = [
        TerminalScheme::FollowTheme,
        TerminalScheme::Andromeda,
        TerminalScheme::GithubLight,
        TerminalScheme::Dracula,
        TerminalScheme::CatppuccinMocha,
        TerminalScheme::SolarizedDark,
        TerminalScheme::GruvboxDark,
        TerminalScheme::TokyoNight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TerminalScheme::FollowTheme => tr("Match app theme"),
            TerminalScheme::Andromeda => "Andromeda",
            TerminalScheme::GithubLight => "GitHub Light",
            TerminalScheme::Dracula => "Dracula",
            TerminalScheme::CatppuccinMocha => "Catppuccin Mocha",
            TerminalScheme::SolarizedDark => "Solarized Dark",
            TerminalScheme::GruvboxDark => "Gruvbox Dark",
            TerminalScheme::TokyoNight => "Tokyo Night",
        }
    }
}

/// When flint asks the flint server whether a newer build is out.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChecks {
    /// On every start and every six hours while the app runs.
    OnStart,
    /// Only when the user presses Check now.
    Manual,
}

/// Where a session puts the terminal relative to its file panes.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalPosition {
    /// Files on top, terminal under them.
    #[default]
    Below,
    /// Terminal on the left, files on the right.
    Beside,
}

/// The column the file lists sort by.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileSortKey {
    #[default]
    Name,
    Type,
    Perms,
    Size,
    Modified,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileSortDir {
    #[default]
    Asc,
    Desc,
}

/// What a sidebar host row shows on its right when it has no status text.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostSubtitle {
    /// When a closed host was last opened; nothing for an open one.
    #[default]
    LastOpened,
    /// host[:port]
    Address,
    /// user@host[:port]
    UserAtHost,
    None,
}

impl HostSubtitle {
    pub const ALL: [HostSubtitle; 4] = [
        HostSubtitle::LastOpened,
        HostSubtitle::Address,
        HostSubtitle::UserAtHost,
        HostSubtitle::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            HostSubtitle::LastOpened => tr("Last opened"),
            HostSubtitle::Address => tr("Address"),
            HostSubtitle::UserAtHost => "user@host",
            HostSubtitle::None => tr("Nothing"),
        }
    }
}

/// Where the open sessions are listed.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabsPlacement {
    #[default]
    Sidebar,
    /// Along the top of the window. The sidebar is then only beside the hosts.
    Top,
}

impl TabsPlacement {
    pub const ALL: [TabsPlacement; 2] = [TabsPlacement::Sidebar, TabsPlacement::Top];

    pub fn label(self) -> &'static str {
        match self {
            TabsPlacement::Sidebar => tr("In the sidebar"),
            TabsPlacement::Top => tr("On top"),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostListStyle {
    #[default]
    Rows,
    Cards,
}

impl HostListStyle {
    pub const ALL: [HostListStyle; 2] = [HostListStyle::Rows, HostListStyle::Cards];

    pub fn label(self) -> &'static str {
        match self {
            HostListStyle::Rows => tr("Rows"),
            HostListStyle::Cards => tr("Cards"),
        }
    }
}

/// A block of the server panel the user can hide.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelSection {
    Cpu,
    Memory,
    Network,
    Disks,
    System,
    Addresses,
    Connection,
    Snippets,
    Tools,
}

impl PanelSection {
    /// The sections that need live readings from the server.
    const METRICS: [PanelSection; 4] = [
        PanelSection::Cpu,
        PanelSection::Memory,
        PanelSection::Network,
        PanelSection::Disks,
    ];

    pub const ALL: [PanelSection; 9] = [
        PanelSection::Cpu,
        PanelSection::Memory,
        PanelSection::Network,
        PanelSection::Disks,
        PanelSection::System,
        PanelSection::Addresses,
        PanelSection::Connection,
        PanelSection::Snippets,
        PanelSection::Tools,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PanelSection::Cpu => tr("CPU"),
            PanelSection::Memory => tr("Memory"),
            PanelSection::Network => tr("Network"),
            PanelSection::Disks => tr("Disks"),
            PanelSection::System => tr("System info"),
            PanelSection::Addresses => tr("IP addresses"),
            PanelSection::Connection => tr("Connection"),
            PanelSection::Snippets => tr("Snippets tab"),
            PanelSection::Tools => tr("Tools tab"),
        }
    }
}

/// An answer to "What do you use?". It only shows or hides parts of the app.
pub struct UsedFeature {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub is_shown: fn(&Preferences) -> bool,
    pub set_shown: fn(&mut Preferences, bool),
}

pub static USED_FEATURES: [UsedFeature; 6] = [
    UsedFeature {
        id: "uses-tools",
        title: key!("Docker and services"),
        description: key!("Containers, services, processes, ports and tmux of a server"),
        is_shown: |prefs| prefs.has_panel_section(PanelSection::Tools),
        set_shown: |prefs, is_shown| prefs.set_panel_section(PanelSection::Tools, is_shown),
    },
    UsedFeature {
        id: "uses-metrics",
        title: key!("Server load"),
        description: key!("CPU, memory, disks and network"),
        is_shown: Preferences::has_any_metric,
        set_shown: |prefs, is_shown| {
            for section in PanelSection::METRICS {
                prefs.set_panel_section(section, is_shown);
            }
        },
    },
    UsedFeature {
        id: "uses-local-terminal",
        title: key!("Terminal on this computer"),
        description: key!("A local shell next to your servers"),
        is_shown: |prefs| prefs.is_local_terminal_shown,
        set_shown: |prefs, is_shown| prefs.is_local_terminal_shown = is_shown,
    },
    UsedFeature {
        id: "uses-agents",
        title: key!("AI agents"),
        description: key!("Let Claude Code and others work on hosts you choose"),
        is_shown: |prefs| prefs.is_agents_shown,
        set_shown: |prefs, is_shown| prefs.is_agents_shown = is_shown,
    },
    UsedFeature {
        id: "uses-old-servers",
        title: key!("Old servers and routers"),
        description: key!("Allows old, weak encryption for the hosts you pick"),
        is_shown: |prefs| prefs.is_old_servers_shown,
        set_shown: |prefs, is_shown| prefs.is_old_servers_shown = is_shown,
    },
    UsedFeature {
        id: "uses-x11",
        title: key!("Programs with windows on servers"),
        description: key!("Shows their windows here, for the hosts you pick"),
        is_shown: |prefs| prefs.is_x11_shown,
        set_shown: |prefs, is_shown| prefs.is_x11_shown = is_shown,
    },
];

pub const RECENT_HOSTS_LIMITS: [usize; 3] = [3, 6, 10];
const DEFAULT_RECENT_HOSTS_LIMIT: usize = 6;

/// Whose folders a file pane shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderOwner {
    ThisComputer,
    Host(uuid::Uuid),
}

pub const MAX_FOLDER_BOOKMARKS: usize = 50;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderBookmarks {
    this_computer: Vec<String>,
    hosts: BTreeMap<uuid::Uuid, Vec<String>>,
}

impl FolderBookmarks {
    pub fn of(&self, owner: FolderOwner) -> &[String] {
        match owner {
            FolderOwner::ThisComputer => &self.this_computer,
            FolderOwner::Host(id) => self.hosts.get(&id).map_or(&[], Vec::as_slice),
        }
    }

    pub fn contains(&self, owner: FolderOwner, path: &str) -> bool {
        self.of(owner).iter().any(|p| is_same_folder(p, path))
    }

    /// Add `path`, or remove it when it is there. False when the list is full.
    fn toggle(&mut self, owner: FolderOwner, path: &str) -> bool {
        let list = match owner {
            FolderOwner::ThisComputer => &mut self.this_computer,
            FolderOwner::Host(id) => self.hosts.entry(id).or_default(),
        };
        let count = list.len();
        list.retain(|p| !is_same_folder(p, path));
        let is_added = list.len() == count && count < MAX_FOLDER_BOOKMARKS;
        if is_added {
            list.push(path.to_string());
        }
        let has_changed = is_added || list.len() < count;
        self.hosts.retain(|_, list| !list.is_empty());
        has_changed
    }
}

/// `Path` compares folder by folder, so `/etc` is `/etc/`.
fn is_same_folder(a: &str, b: &str) -> bool {
    Path::new(a) == Path::new(b)
}

/// Every field carries a serde default so a file written by an older build
/// still loads.
#[derive(Clone, Serialize, Deserialize)]
pub struct Preferences {
    /// Marked in the file panes. Host ids and paths stay on this computer.
    #[serde(default, deserialize_with = "or_default")]
    pub folder_bookmarks: FolderBookmarks,
    #[serde(default, deserialize_with = "or_default")]
    pub window_placement: Cell<Option<WindowPlacement>>,
    #[serde(default, deserialize_with = "or_default")]
    pub language: Language,
    #[serde(default, deserialize_with = "or_default")]
    pub theme: ThemePreference,
    /// Theme ids: a built-in or a file stem in the themes folder.
    #[serde(default = "default_dark_theme", deserialize_with = "or_default")]
    pub dark_theme: String,
    #[serde(default = "default_light_theme", deserialize_with = "or_default")]
    pub light_theme: String,
    /// 0 to 100; 0 turns the window blur off. Read it through
    /// `Preferences::translucency`, which clamps a hand-edited value.
    #[serde(
        default = "default_translucency",
        deserialize_with = "translucency_or_default"
    )]
    pub translucency: u8,
    /// Show the history suggestions popup in the terminal, and read the
    /// server's shell history for it.
    #[serde(default = "default_true")]
    pub is_suggestions_enabled: bool,
    /// macOS: Option+key sends ESC + key (Meta) instead of typing the
    /// character the layout composes.
    #[serde(default)]
    pub is_option_meta: bool,
    /// Shared by every terminal, so zoom carries over to new tabs and to
    /// the next start. Read it through `Preferences::terminal_font_size`,
    /// which clamps a hand-edited value.
    #[serde(default = "default_terminal_font_size")]
    pub terminal_font_size: f32,
    #[serde(default, deserialize_with = "or_default")]
    pub terminal_font: TerminalFont,
    #[serde(default, deserialize_with = "or_default")]
    pub terminal_scheme: TerminalScheme,
    #[serde(default, deserialize_with = "valid_highlights")]
    pub terminal_highlights: Vec<HighlightRule>,
    /// Any installed family; wins over `terminal_font` when set.
    #[serde(default, deserialize_with = "or_default")]
    pub terminal_font_family: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub terminal_cursor_shape: TerminalCursorShape,
    #[serde(default, deserialize_with = "or_default")]
    pub is_terminal_cursor_blinking: bool,
    /// Read the numbers below through their getters, which clamp a hand-edited value.
    #[serde(
        default = "default_terminal_line_height",
        deserialize_with = "or_default"
    )]
    pub terminal_line_height: f32,
    #[serde(
        default = "default_terminal_scrollback_lines",
        deserialize_with = "or_default"
    )]
    pub terminal_scrollback_lines: usize,
    #[serde(default = "default_terminal_padding", deserialize_with = "or_default")]
    pub terminal_padding: f32,
    #[serde(default, deserialize_with = "or_default")]
    pub terminal_bell: TerminalBell,
    /// A system notification when a long command ends while flint is in the background.
    #[serde(default = "default_true")]
    pub is_command_notice_on: bool,
    #[serde(
        default = "default_terminal_keepalive_secs",
        deserialize_with = "or_default"
    )]
    pub terminal_keepalive_secs: u64,
    /// What servers print goes to unencrypted files. Only for this computer, and never turned
    /// on by a file or by sync.
    #[serde(default)]
    pub is_session_recording: bool,
    /// `None` is `session_recording::default_folder`.
    #[serde(default, deserialize_with = "or_default")]
    pub session_log_folder: Option<String>,
    /// Socket path of the SSH agent to use, as the user wrote it. `None` is the system's
    /// agent. Only for this computer, and Windows has no choice.
    #[serde(default, deserialize_with = "or_default")]
    pub ssh_agent: Option<String>,
    /// Whole-interface zoom. `None` follows the display, see `theme::auto_ui_scale`.
    #[serde(default, deserialize_with = "or_default")]
    pub ui_scale: Option<f32>,
    /// Family of the interface font. `None` is the system font.
    #[serde(default, deserialize_with = "or_default")]
    pub ui_font_family: Option<String>,
    /// Read it through `Preferences::ui_font_size`, which clamps a hand-edited value.
    #[serde(default = "default_ui_font_size")]
    pub ui_font_size: f32,
    /// Family for addresses, paths and other data text. `None` is the bundled Cascadia Code.
    #[serde(default, deserialize_with = "or_default")]
    pub mono_font_family: Option<String>,
    /// `None` until the user answers the question, and until then the app
    /// makes no update request on its own. Set by `load_from` from the raw
    /// file, see `update_checks_in`.
    #[serde(default, deserialize_with = "or_default")]
    pub update_checks: Option<UpdateChecks>,
    /// Shared by every session, so the layout picked once stays.
    #[serde(default, deserialize_with = "or_default")]
    pub terminal_position: TerminalPosition,
    /// Whether a session shows the second file pane (this computer or
    /// another server) next to the session's own files. Off by default: most
    /// uploads come from Finder or Explorer.
    #[serde(default)]
    pub is_second_pane_shown: bool,
    /// Whether a server just opened shows its files beside the terminal. Off for a new
    /// install; a file without the choice is from 0.3.2 or older, where they always showed.
    #[serde(default = "default_true")]
    pub is_files_shown_on_open: bool,
    #[serde(default)]
    pub tabs_placement: TabsPlacement,
    #[serde(default)]
    pub host_list_style: HostListStyle,
    /// Whether the main window shows the hosts sidebar.
    #[serde(default = "default_true")]
    pub is_sidebar_shown: bool,
    /// The vault key is in the OS store behind Touch ID or Windows Hello.
    #[serde(default)]
    pub is_touch_id_enabled: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub remember_unlock: RememberUnlock,
    #[serde(default, deserialize_with = "or_default")]
    pub lock_after: LockAfter,
    #[serde(default)]
    pub is_locked_on_sleep: bool,
    /// Whether a session shows the server panel on its right.
    #[serde(default)]
    pub is_server_panel_shown: bool,
    /// Read the widths through their getters, which clamp a hand-edited value.
    /// `None` until the sidebar's edge is dragged: the theme's width.
    #[serde(default)]
    pub sidebar_width: Option<f32>,
    /// Whether the hosts screen shows the selected host on its right.
    #[serde(default)]
    pub is_inspector_shown: bool,
    #[serde(default = "default_server_panel_width")]
    pub server_panel_width: f32,
    #[serde(default, deserialize_with = "or_default")]
    pub hidden_panel_sections: Vec<PanelSection>,
    /// The command that edits a remote file in a terminal tab. Read it
    /// through `Preferences::editor_command`, which fills in an empty one.
    #[serde(default = "default_editor_command")]
    pub editor_command: String,
    /// Double-click and Enter on a remote file run `editor_command` instead
    /// of opening the file on this computer.
    #[serde(default)]
    pub is_editor_default_open: bool,
    /// Shortcuts the user changed, see `ui::keymap`.
    #[serde(default, deserialize_with = "valid_shortcuts")]
    pub shortcuts: crate::ui::keymap::Overrides,
    /// Hosts pinned to the top of the sidebar, in pin order. Synced through the vault, not the
    /// settings file, see `sidebar_layout`.
    #[serde(default, deserialize_with = "or_default")]
    pub pinned_hosts: Vec<uuid::Uuid>,
    /// Folders unfolded in the sidebar. Ids, as the names are vault data.
    #[serde(default, deserialize_with = "or_default")]
    pub open_sidebar_groups: Vec<uuid::Uuid>,
    #[serde(default = "default_true")]
    pub is_recent_hosts_shown: bool,
    /// Read it through `Preferences::recent_hosts_limit`.
    #[serde(
        default = "default_recent_hosts_limit",
        deserialize_with = "or_default"
    )]
    pub recent_hosts_limit: usize,
    #[serde(default, deserialize_with = "or_default")]
    pub host_subtitle: HostSubtitle,
    #[serde(default)]
    pub is_sidebar_compact: bool,
    /// Distro icons in the sidebar in their brand colours, not one muted one.
    #[serde(default = "default_true")]
    pub is_sidebar_icons_colored: bool,
    #[serde(default = "default_true")]
    pub is_sidebar_groups_shown: bool,
    #[serde(default = "default_true")]
    pub is_sidebar_pinned_shown: bool,
    #[serde(default = "default_true")]
    pub is_feedback_button_shown: bool,
    /// The buttons that open a terminal on this computer.
    #[serde(default = "default_true")]
    pub is_local_terminal_shown: bool,
    /// Off for a new user. A file without it is from someone who already had the section.
    #[serde(default = "default_true")]
    pub is_agents_shown: bool,
    #[serde(default)]
    pub is_old_servers_shown: bool,
    #[serde(default)]
    pub is_x11_shown: bool,
    /// The sidebar card offering the Termius import was closed or used.
    #[serde(default)]
    pub is_termius_offer_retired: bool,
    /// The sort of the file panes, so it outlives a restart.
    #[serde(default, deserialize_with = "or_default")]
    pub file_sort: (FileSortKey, FileSortDir),
    /// Selecting text in the terminal copies it.
    #[serde(default)]
    pub is_copy_on_select: bool,
    /// Replaces the old relative `pane_translucency` key, which is ignored.
    #[serde(default, deserialize_with = "or_default")]
    pub pane_transparency: PaneTransparency,
    #[serde(default, deserialize_with = "or_default")]
    pub app_icon: AppIcon,
    /// Tells this device's synced settings from another's. Made once, see `settings_sync`.
    #[serde(default, deserialize_with = "or_default")]
    pub device_id: Option<uuid::Uuid>,
    /// The synced settings version last applied or turned down here, so it is not offered again.
    #[serde(default, deserialize_with = "or_default")]
    pub applied_settings_version: Option<uuid::Uuid>,
    /// Apply settings from other devices without asking.
    #[serde(default)]
    pub is_settings_auto_applied: bool,
    /// The version that ran last, see `take_updated_from`. `None` without a file that loads.
    #[serde(default, deserialize_with = "or_default")]
    pub seen_version: Option<String>,
    /// The offered version that the title bar no longer shows.
    #[serde(default, deserialize_with = "or_default")]
    pub skipped_version: Option<String>,
}

/// The last version that did not write `seen_version`.
const LAST_UNMARKED_VERSION: &str = "0.2.8";

/// The strongest see-through a pane can be set to, in percent.
pub const MAX_PANE_TRANSPARENCY: u8 = 60;

/// Each pane's own see-through in percent (alpha = 1 - value / 100), on top of
/// the master translucency. `None` follows the theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaneTransparency {
    #[serde(default, deserialize_with = "or_default")]
    pub sidebar: Option<u8>,
    /// The list, the file panes and the settings page.
    #[serde(default, deserialize_with = "or_default")]
    pub content: Option<u8>,
    /// The inspector, the host form and the server panel.
    #[serde(default, deserialize_with = "or_default")]
    pub side_panel: Option<u8>,
    #[serde(default, deserialize_with = "or_default")]
    pub terminal: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Sidebar,
    Content,
    SidePanel,
    Terminal,
}

impl PaneTransparency {
    pub fn get(&self, pane: Pane) -> Option<u8> {
        match pane {
            Pane::Sidebar => self.sidebar,
            Pane::Content => self.content,
            Pane::SidePanel => self.side_panel,
            Pane::Terminal => self.terminal,
        }
    }

    pub fn set(&mut self, pane: Pane, amount: u8) {
        let slot = match pane {
            Pane::Sidebar => &mut self.sidebar,
            Pane::Content => &mut self.content,
            Pane::SidePanel => &mut self.side_panel,
            Pane::Terminal => &mut self.terminal,
        };
        *slot = Some(amount.min(MAX_PANE_TRANSPARENCY));
    }

    pub fn is_any_set(&self) -> bool {
        *self != Self::default()
    }
}

/// The update answer the raw file holds. Read on its own so that a file that
/// does not load as a whole keeps it: one value this build does not know must
/// not undo the answer.
///
/// Files from 0.1.x have `is_update_check_enabled` instead. Its `true` was
/// only the default, so just `false` counts as an answer.
fn update_checks_in(data: &[u8]) -> Option<UpdateChecks> {
    let file = serde_json::from_slice::<serde_json::Value>(data).ok()?;
    if let Ok(answer) = UpdateChecks::deserialize(&file["update_checks"]) {
        return Some(answer);
    }
    (file["is_update_check_enabled"] == false).then_some(UpdateChecks::Manual)
}

/// Read from the raw file, like `update_checks_in`.
fn is_flag_set_in(data: &[u8], name: &str) -> bool {
    serde_json::from_slice::<serde_json::Value>(data).is_ok_and(|file| file[name] == true)
}

/// A value this build does not know, such as a scheme added later, falls
/// back to the default for that field only.
pub(crate) fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

/// A hand-edited value that is not a whole number gives the default.
fn translucency_or_default<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_u64()
        .map_or(default_translucency(), |amount| amount.min(100) as u8))
}

/// A hand-edited chord gpui cannot parse would panic when bound, so it is
/// dropped here and the command keeps its default. Other entries stay.
fn valid_shortcuts<'de, D>(deserializer: D) -> Result<crate::ui::keymap::Overrides, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let entries: std::collections::BTreeMap<String, serde_json::Value> = or_default(deserializer)?;
    let shortcuts = entries
        .into_iter()
        .filter_map(|(id, value)| match value {
            serde_json::Value::Null => Some((id, None)),
            serde_json::Value::String(chord) if crate::ui::keymap::is_valid_chord(&chord) => {
                Some((id, Some(chord)))
            }
            value => {
                tracing::warn!(id, %value, "invalid shortcut in preferences, using the default");
                None
            }
        })
        .collect();
    Ok(shortcuts)
}

/// A broken rule, or one with a colour of a newer flint, is dropped and the others stay.
/// Whether a pattern compiles is not checked: that is slow, and settings are read often.
fn valid_highlights<'de, D>(deserializer: D) -> Result<Vec<HighlightRule>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let entries: Vec<serde_json::Value> = or_default(deserializer)?;
    let rules = entries
        .into_iter()
        .filter_map(|entry| HighlightRule::deserialize(entry).ok())
        .filter(HighlightRule::has_valid_length)
        .take(MAX_RULES);
    Ok(rules.collect())
}

fn default_true() -> bool {
    true
}

fn default_recent_hosts_limit() -> usize {
    DEFAULT_RECENT_HOSTS_LIMIT
}

/// A hand-edited or synced value outside the choices falls back to the default.
fn valid_recent_hosts_limit(limit: usize) -> usize {
    if RECENT_HOSTS_LIMITS.contains(&limit) {
        limit
    } else {
        DEFAULT_RECENT_HOSTS_LIMIT
    }
}

fn default_editor_command() -> String {
    DEFAULT_EDITOR_COMMAND.to_string()
}

fn default_terminal_font_size() -> f32 {
    DEFAULT_TERMINAL_FONT_SIZE
}

fn default_ui_font_size() -> f32 {
    DEFAULT_UI_FONT_SIZE
}

/// The server panel starts as wide as the theme's inspector.
pub fn default_server_panel_width() -> f32 {
    crate::theme::inspector_width()
}

/// A size the terminal can lay out. The file is hand-editable, so the stored
/// number can be anything, including one that is not a number.
fn clamp_terminal_font_size(size: f32) -> f32 {
    clamp_or_default(
        size,
        DEFAULT_TERMINAL_FONT_SIZE,
        MIN_TERMINAL_FONT_SIZE,
        MAX_TERMINAL_FONT_SIZE,
    )
}

fn clamp_sidebar_width(width: f32) -> f32 {
    clamp_or_default(
        width,
        crate::theme::default_sidebar_width(),
        MIN_SIDEBAR_WIDTH,
        MAX_SIDEBAR_WIDTH,
    )
}

fn clamp_server_panel_width(width: f32) -> f32 {
    clamp_or_default(
        width,
        default_server_panel_width(),
        MIN_SERVER_PANEL_WIDTH,
        MAX_SERVER_PANEL_WIDTH,
    )
}

fn default_dark_theme() -> String {
    crate::theme::DEFAULT_DARK.to_string()
}

fn default_light_theme() -> String {
    crate::theme::DEFAULT_LIGHT.to_string()
}

/// Windows starts solid: gpui draws text without ClearType on a see-through
/// window, and small text is hard to read there.
fn default_translucency() -> u8 {
    if cfg!(target_os = "windows") {
        0
    } else {
        100
    }
}

fn clamp_ui_font_size(size: f32) -> f32 {
    clamp_or_default(
        size,
        DEFAULT_UI_FONT_SIZE,
        MIN_UI_FONT_SIZE,
        MAX_UI_FONT_SIZE,
    )
}

fn default_terminal_line_height() -> f32 {
    DEFAULT_TERMINAL_LINE_HEIGHT
}

fn default_terminal_scrollback_lines() -> usize {
    DEFAULT_TERMINAL_SCROLLBACK_LINES
}

fn default_terminal_padding() -> f32 {
    DEFAULT_TERMINAL_PADDING
}

fn default_terminal_keepalive_secs() -> u64 {
    DEFAULT_TERMINAL_KEEPALIVE_SECS
}

fn clamp_terminal_line_height(height: f32) -> f32 {
    clamp_or_default(height, DEFAULT_TERMINAL_LINE_HEIGHT, 1.0, 1.6)
}

fn clamp_terminal_padding(padding: f32) -> f32 {
    clamp_or_default(padding, DEFAULT_TERMINAL_PADDING, 0., 24.)
}

fn clamp_or_default(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if !value.is_finite() {
        return default;
    }
    value.clamp(min, max)
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            folder_bookmarks: FolderBookmarks::default(),
            window_placement: Cell::new(None),
            language: Language::default(),
            theme: ThemePreference::default(),
            dark_theme: default_dark_theme(),
            light_theme: default_light_theme(),
            translucency: default_translucency(),
            is_suggestions_enabled: true,
            is_option_meta: false,
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            terminal_font: TerminalFont::default(),
            terminal_scheme: TerminalScheme::default(),
            terminal_highlights: Vec::new(),
            terminal_font_family: None,
            terminal_cursor_shape: TerminalCursorShape::default(),
            is_terminal_cursor_blinking: false,
            terminal_line_height: DEFAULT_TERMINAL_LINE_HEIGHT,
            terminal_scrollback_lines: DEFAULT_TERMINAL_SCROLLBACK_LINES,
            terminal_padding: DEFAULT_TERMINAL_PADDING,
            terminal_bell: TerminalBell::default(),
            is_command_notice_on: true,
            terminal_keepalive_secs: DEFAULT_TERMINAL_KEEPALIVE_SECS,
            is_session_recording: false,
            session_log_folder: None,
            ssh_agent: None,
            ui_scale: None,
            ui_font_family: None,
            ui_font_size: DEFAULT_UI_FONT_SIZE,
            mono_font_family: None,
            update_checks: None,
            terminal_position: TerminalPosition::default(),
            is_second_pane_shown: false,
            is_files_shown_on_open: false,
            tabs_placement: TabsPlacement::default(),
            host_list_style: HostListStyle::default(),
            is_sidebar_shown: true,
            is_touch_id_enabled: false,
            remember_unlock: RememberUnlock::Never,
            lock_after: LockAfter::Never,
            is_locked_on_sleep: false,
            is_server_panel_shown: false,
            sidebar_width: None,
            is_inspector_shown: false,
            server_panel_width: default_server_panel_width(),
            hidden_panel_sections: Vec::new(),
            editor_command: default_editor_command(),
            is_editor_default_open: false,
            shortcuts: Default::default(),
            pinned_hosts: Vec::new(),
            open_sidebar_groups: Vec::new(),
            is_recent_hosts_shown: true,
            recent_hosts_limit: DEFAULT_RECENT_HOSTS_LIMIT,
            host_subtitle: HostSubtitle::default(),
            is_sidebar_compact: false,
            is_sidebar_icons_colored: true,
            is_sidebar_groups_shown: true,
            is_sidebar_pinned_shown: true,
            is_feedback_button_shown: true,
            is_local_terminal_shown: true,
            is_agents_shown: false,
            is_old_servers_shown: false,
            is_x11_shown: false,
            is_termius_offer_retired: false,
            file_sort: Default::default(),
            is_copy_on_select: false,
            pane_transparency: PaneTransparency::default(),
            app_icon: AppIcon::default(),
            device_id: None,
            applied_settings_version: None,
            is_settings_auto_applied: false,
            seen_version: None,
            skipped_version: None,
        }
    }
}

impl gpui::Global for Preferences {}

impl Preferences {
    /// Whether terminal suggestions are on. True when the preferences were
    /// never loaded, which matches the default.
    pub fn is_suggestions_enabled(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_suggestions_enabled)
    }

    /// Whether Option acts as Meta in the terminal. False when the
    /// preferences were never loaded, which matches the default.
    pub fn is_option_meta(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_option_meta)
    }

    /// `None` when the user has not answered, or the preferences were never
    /// loaded.
    pub fn update_checks(cx: &gpui::App) -> Option<UpdateChecks> {
        cx.try_global::<Self>()
            .and_then(|prefs| prefs.update_checks)
    }

    pub fn terminal_font_size(cx: &gpui::App) -> f32 {
        cx.try_global::<Self>()
            .map_or(DEFAULT_TERMINAL_FONT_SIZE, |prefs| {
                clamp_terminal_font_size(prefs.terminal_font_size)
            })
    }

    /// The theme id used in light or in dark mode.
    pub fn theme_id(is_light: bool, cx: &gpui::App) -> String {
        let chosen = cx.try_global::<Self>().map(|prefs| {
            if is_light {
                prefs.light_theme.clone()
            } else {
                prefs.dark_theme.clone()
            }
        });
        match chosen {
            Some(id) if !id.is_empty() => id,
            _ if is_light => default_light_theme(),
            _ => default_dark_theme(),
        }
    }

    pub fn translucency(cx: &gpui::App) -> u8 {
        cx.try_global::<Self>()
            .map_or(default_translucency(), |prefs| prefs.translucency.min(100))
    }

    pub fn ui_scale(cx: &gpui::App) -> Option<f32> {
        cx.try_global::<Self>()
            .and_then(|prefs| prefs.ui_scale)
            .filter(|scale| scale.is_finite())
            .map(|scale| scale.clamp(0.75, 2.0))
    }

    pub fn ui_font_size(cx: &gpui::App) -> f32 {
        cx.try_global::<Self>()
            .map_or(DEFAULT_UI_FONT_SIZE, |prefs| {
                clamp_ui_font_size(prefs.ui_font_size)
            })
    }

    pub fn terminal_font(cx: &gpui::App) -> TerminalFont {
        cx.try_global::<Self>()
            .map(|prefs| prefs.terminal_font)
            .unwrap_or_default()
    }

    pub fn terminal_font_family(cx: &gpui::App) -> Option<String> {
        cx.try_global::<Self>()
            .and_then(|prefs| prefs.terminal_font_family.clone())
            .filter(|family| !family.is_empty())
    }

    pub fn terminal_cursor_shape(cx: &gpui::App) -> TerminalCursorShape {
        cx.try_global::<Self>()
            .map(|prefs| prefs.terminal_cursor_shape)
            .unwrap_or_default()
    }

    pub fn is_terminal_cursor_blinking(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_terminal_cursor_blinking)
    }

    /// Row height as a multiple of the font size.
    pub fn terminal_line_height(cx: &gpui::App) -> f32 {
        cx.try_global::<Self>()
            .map_or(DEFAULT_TERMINAL_LINE_HEIGHT, |prefs| {
                clamp_terminal_line_height(prefs.terminal_line_height)
            })
    }

    /// Space in pixels between the terminal's edges and its text.
    pub fn terminal_padding(cx: &gpui::App) -> f32 {
        cx.try_global::<Self>()
            .map_or(DEFAULT_TERMINAL_PADDING, |prefs| {
                clamp_terminal_padding(prefs.terminal_padding)
            })
    }

    pub fn terminal_scrollback_lines(cx: &gpui::App) -> usize {
        cx.try_global::<Self>()
            .map_or(DEFAULT_TERMINAL_SCROLLBACK_LINES, |prefs| {
                prefs.clamped_scrollback_lines()
            })
    }

    pub fn terminal_highlights(cx: &gpui::App) -> &[HighlightRule] {
        cx.try_global::<Self>()
            .map_or(&[], |prefs| &prefs.terminal_highlights)
    }

    pub fn terminal_bell(cx: &gpui::App) -> TerminalBell {
        cx.try_global::<Self>()
            .map(|prefs| prefs.terminal_bell)
            .unwrap_or_default()
    }

    pub fn is_command_notice_on(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_command_notice_on)
    }

    pub fn is_session_recording(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_session_recording)
    }

    /// `None` when the OS gives no data folder.
    pub fn session_log_folder(cx: &gpui::App) -> Option<PathBuf> {
        let chosen = cx.global::<Self>().session_log_folder.as_ref();
        chosen
            .map(PathBuf::from)
            .or_else(crate::ui::session_recording::default_folder)
    }

    /// 0 means keepalive is off.
    pub fn terminal_keepalive_secs(cx: &gpui::App) -> u64 {
        cx.try_global::<Self>()
            .map_or(DEFAULT_TERMINAL_KEEPALIVE_SECS, |prefs| {
                prefs.clamped_keepalive_secs()
            })
    }

    fn clamped_scrollback_lines(&self) -> usize {
        self.terminal_scrollback_lines.clamp(1_000, 100_000)
    }

    fn clamped_keepalive_secs(&self) -> u64 {
        self.terminal_keepalive_secs.min(600)
    }

    /// flint-core reads these when it opens a terminal or a connection.
    fn apply_to_core(&self) {
        if !self.is_session_recording {
            crate::ui::session_recording::stop();
        }
        flint_core::term_emulator::set_scrollback_lines(self.clamped_scrollback_lines());
        let keepalive = self.clamped_keepalive_secs();
        flint_core::ssh::set_keepalive_interval(
            (keepalive > 0).then(|| Duration::from_secs(keepalive)),
        );
        #[cfg(unix)]
        flint_core::ssh_agent::set_agent_socket(crate::ssh_agents::socket(
            self.ssh_agent.as_deref(),
        ));
    }

    pub fn terminal_scheme(cx: &gpui::App) -> TerminalScheme {
        cx.try_global::<Self>()
            .map(|prefs| prefs.terminal_scheme)
            .unwrap_or_default()
    }

    pub fn app_icon(cx: &gpui::App) -> AppIcon {
        cx.try_global::<Self>()
            .map(|prefs| prefs.app_icon)
            .unwrap_or_default()
    }

    pub fn terminal_position(cx: &gpui::App) -> TerminalPosition {
        cx.try_global::<Self>()
            .map(|prefs| prefs.terminal_position)
            .unwrap_or_default()
    }

    pub fn is_second_pane_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_second_pane_shown)
    }

    pub fn is_files_shown_on_open(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_files_shown_on_open)
    }

    pub fn is_tabs_on_top(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.tabs_placement == TabsPlacement::Top)
    }

    /// The sidebar is beside a session too, not only beside the host list.
    pub fn is_sidebar_beside_tabs(cx: &gpui::App) -> bool {
        Self::is_sidebar_shown(cx) && !Self::is_tabs_on_top(cx)
    }

    pub fn is_host_cards(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.host_list_style == HostListStyle::Cards)
    }

    pub fn is_termius_layout(&self) -> bool {
        self.tabs_placement == TabsPlacement::Top && self.host_list_style == HostListStyle::Cards
    }

    pub fn set_termius_layout(&mut self, is_on: bool) {
        (self.tabs_placement, self.host_list_style) = if is_on {
            (TabsPlacement::Top, HostListStyle::Cards)
        } else {
            Default::default()
        };
    }

    pub fn pane_transparency(cx: &gpui::App) -> PaneTransparency {
        cx.try_global::<Self>()
            .map(|prefs| prefs.pane_transparency)
            .unwrap_or_default()
    }

    /// True when the preferences were never loaded, which matches the default.
    pub fn is_sidebar_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_sidebar_shown)
    }

    pub fn is_touch_id_enabled(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_touch_id_enabled)
    }

    pub fn lock_after(cx: &gpui::App) -> LockAfter {
        cx.try_global::<Self>()
            .map_or(LockAfter::Never, |prefs| prefs.lock_after)
    }

    pub fn is_locked_on_sleep(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_locked_on_sleep)
    }

    pub fn remember_unlock(cx: &gpui::App) -> RememberUnlock {
        cx.try_global::<Self>()
            .map_or(RememberUnlock::Never, |prefs| prefs.remember_unlock)
    }

    pub fn is_server_panel_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_server_panel_shown)
    }

    pub fn sidebar_width(cx: &gpui::App) -> f32 {
        cx.try_global::<Self>()
            .and_then(|prefs| prefs.sidebar_width)
            .map_or_else(crate::theme::default_sidebar_width, clamp_sidebar_width)
    }

    pub fn is_inspector_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_inspector_shown)
    }

    pub fn server_panel_width(cx: &gpui::App) -> f32 {
        cx.try_global::<Self>()
            .map_or_else(default_server_panel_width, |prefs| {
                clamp_server_panel_width(prefs.server_panel_width)
            })
    }

    pub fn editor_command(cx: &gpui::App) -> String {
        let command = cx
            .try_global::<Self>()
            .map_or("", |prefs| prefs.editor_command.trim());
        if command.is_empty() {
            return DEFAULT_EDITOR_COMMAND.to_string();
        }
        command.to_string()
    }

    pub fn is_editor_default_open(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_editor_default_open)
    }

    pub fn pinned_hosts(cx: &gpui::App) -> Vec<uuid::Uuid> {
        cx.try_global::<Self>()
            .map(|prefs| prefs.pinned_hosts.clone())
            .unwrap_or_default()
    }

    pub fn is_pinned(id: uuid::Uuid, cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.pinned_hosts.contains(&id))
    }

    /// Pin a host at the end of the list, or unpin it.
    pub fn set_pinned(id: uuid::Uuid, is_pinned: bool, cx: &mut gpui::App) {
        Self::update(cx, |prefs| {
            prefs.pinned_hosts.retain(|pinned| *pinned != id);
            if is_pinned {
                prefs.pinned_hosts.push(id);
            }
        });
    }

    pub fn folder_bookmarks(cx: &gpui::App) -> Option<&FolderBookmarks> {
        cx.try_global::<Self>().map(|prefs| &prefs.folder_bookmarks)
    }

    /// Add or remove a bookmark. False when the list is full.
    pub fn toggle_folder_bookmark(owner: FolderOwner, path: &str, cx: &mut gpui::App) -> bool {
        let mut has_changed = false;
        Self::update(cx, |prefs| {
            has_changed = prefs.folder_bookmarks.toggle(owner, path);
        });
        has_changed
    }

    /// Drop what is kept for a host that was deleted.
    pub fn forget_host(id: uuid::Uuid, cx: &mut gpui::App) {
        if Self::is_pinned(id, cx) {
            Self::set_pinned(id, false, cx);
        }
        let has_bookmarks = Self::folder_bookmarks(cx).is_some_and(|b| b.hosts.contains_key(&id));
        if has_bookmarks {
            Self::update(cx, |prefs| {
                prefs.folder_bookmarks.hosts.remove(&id);
            });
        }
    }

    pub fn window_placement(cx: &gpui::App) -> Option<WindowPlacement> {
        cx.try_global::<Self>()?.window_placement.get()
    }

    /// Tells no observer: they would redraw every view on each step of a drag.
    pub fn set_window_placement(placement: WindowPlacement, cx: &mut gpui::App) {
        let Some(prefs) = cx.try_global::<Self>() else {
            return;
        };
        if prefs.window_placement.replace(Some(placement)) != Some(placement) {
            Self::save_when_settled(cx);
        }
    }

    pub fn is_sidebar_group_open(id: uuid::Uuid, cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.open_sidebar_groups.contains(&id))
    }

    pub fn toggle_sidebar_group(id: uuid::Uuid, cx: &mut gpui::App) {
        Self::update(cx, |prefs| {
            let count = prefs.open_sidebar_groups.len();
            prefs.open_sidebar_groups.retain(|open| *open != id);
            if prefs.open_sidebar_groups.len() == count {
                prefs.open_sidebar_groups.push(id);
            }
        });
    }

    /// Put a pinned host where `onto` is, from a drag in the sidebar.
    pub fn move_pin(id: uuid::Uuid, onto: uuid::Uuid, cx: &mut gpui::App) {
        Self::update(cx, |prefs| move_pin(&mut prefs.pinned_hosts, id, onto));
    }

    fn has_panel_section(&self, section: PanelSection) -> bool {
        !self.hidden_panel_sections.contains(&section)
    }

    fn set_panel_section(&mut self, section: PanelSection, is_shown: bool) {
        self.hidden_panel_sections
            .retain(|hidden| *hidden != section);
        if !is_shown {
            self.hidden_panel_sections.push(section);
        }
    }

    fn has_any_metric(&self) -> bool {
        PanelSection::METRICS
            .into_iter()
            .any(|section| self.has_panel_section(section))
    }

    pub fn is_panel_section_shown(section: PanelSection, cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.has_panel_section(section))
    }

    pub fn set_panel_section_shown(section: PanelSection, is_shown: bool, cx: &mut gpui::App) {
        Self::update(cx, |prefs| prefs.set_panel_section(section, is_shown));
    }

    /// With every metric hidden the server is not asked for readings.
    pub fn is_any_metric_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>().is_none_or(Self::has_any_metric)
    }

    pub fn is_local_terminal_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_local_terminal_shown)
    }

    pub fn is_agents_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_agents_shown)
    }

    pub fn is_recent_hosts_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_recent_hosts_shown)
    }

    /// The sidebar's cap on recent hosts.
    pub fn recent_hosts_limit(cx: &gpui::App) -> usize {
        cx.try_global::<Self>()
            .map_or(DEFAULT_RECENT_HOSTS_LIMIT, |prefs| {
                valid_recent_hosts_limit(prefs.recent_hosts_limit)
            })
    }

    /// The part of the sidebar that syncs with the vault.
    pub fn sidebar_layout(&self) -> SidebarLayout {
        SidebarLayout {
            pinned: self.pinned_hosts.clone(),
            is_pinned_shown: self.is_sidebar_pinned_shown,
            is_recent_shown: self.is_recent_hosts_shown,
            is_groups_shown: self.is_sidebar_groups_shown,
            recent_limit: valid_recent_hosts_limit(self.recent_hosts_limit) as u32,
        }
    }

    pub fn set_sidebar_layout(&mut self, layout: &SidebarLayout) {
        self.pinned_hosts = layout.pinned.clone();
        self.is_sidebar_pinned_shown = layout.is_pinned_shown;
        self.is_recent_hosts_shown = layout.is_recent_shown;
        self.is_sidebar_groups_shown = layout.is_groups_shown;
        self.recent_hosts_limit = valid_recent_hosts_limit(layout.recent_limit as usize);
    }

    pub fn host_subtitle(cx: &gpui::App) -> HostSubtitle {
        cx.try_global::<Self>()
            .map(|prefs| prefs.host_subtitle)
            .unwrap_or_default()
    }

    pub fn is_sidebar_compact(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_sidebar_compact)
    }

    pub fn is_sidebar_icons_colored(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_sidebar_icons_colored)
    }

    pub fn is_sidebar_groups_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_sidebar_groups_shown)
    }

    pub fn is_sidebar_pinned_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_sidebar_pinned_shown)
    }

    pub fn is_feedback_button_shown(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|prefs| prefs.is_feedback_button_shown)
    }

    pub fn file_sort(cx: &gpui::App) -> (FileSortKey, FileSortDir) {
        cx.try_global::<Self>()
            .map(|prefs| prefs.file_sort)
            .unwrap_or_default()
    }

    pub fn is_copy_on_select(cx: &gpui::App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|prefs| prefs.is_copy_on_select)
    }

    /// Change the preferences now and write them to disk once they settle.
    pub fn update(cx: &mut gpui::App, change: impl FnOnce(&mut Self)) {
        change(cx.default_global::<Self>());
        cx.default_global::<Self>().apply_to_core();
        Self::save_when_settled(cx);
    }

    /// Set the font size of every terminal. The write to disk waits until the
    /// size settles, so holding the zoom shortcut gives one write.
    pub fn set_terminal_font_size(size: f32, cx: &mut gpui::App) {
        let size = clamp_terminal_font_size(size);
        if Self::terminal_font_size(cx) == size {
            return;
        }
        cx.default_global::<Self>().terminal_font_size = size;
        Self::save_when_settled(cx);
    }

    pub fn set_ui_font_size(size: f32, cx: &mut gpui::App) {
        let size = clamp_ui_font_size(size);
        Self::update(cx, |prefs| prefs.ui_font_size = size);
    }

    pub fn set_sidebar_width(width: f32, cx: &mut gpui::App) {
        let width = clamp_sidebar_width(width);
        if Self::sidebar_width(cx) == width {
            return;
        }
        cx.default_global::<Self>().sidebar_width = Some(width);
        Self::save_when_settled(cx);
    }

    /// Back to the theme's width.
    pub fn reset_sidebar_width(cx: &mut gpui::App) {
        Self::update(cx, |prefs| prefs.sidebar_width = None);
    }

    pub fn set_server_panel_width(width: f32, cx: &mut gpui::App) {
        let width = clamp_server_panel_width(width);
        if Self::server_panel_width(cx) == width {
            return;
        }
        cx.default_global::<Self>().server_panel_width = width;
        Self::save_when_settled(cx);
    }

    /// Writes once no change came for `SAVE_DELAY`, so a drag, typing or a
    /// held shortcut gives one write.
    fn save_when_settled(cx: &mut gpui::App) {
        let change = SAVE_CHANGE.fetch_add(1, Ordering::Relaxed) + 1;
        IS_SAVE_PENDING.store(true, Ordering::Relaxed);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            // A later change started its own timer and will do the write.
            if SAVE_CHANGE.load(Ordering::Relaxed) == change {
                cx.update(Self::flush);
            }
        })
        .detach();
    }

    /// Writes a change that is still waiting for its delay. Written on the
    /// main thread: a copy written from another thread could land after a
    /// newer save and put an old value back.
    pub fn flush(cx: &mut gpui::App) {
        if !IS_SAVE_PENDING.swap(false, Ordering::Relaxed) {
            return;
        }
        let Some(prefs) = cx.try_global::<Self>() else {
            return;
        };
        if let Err(e) = prefs.save() {
            tracing::warn!(?e, "failed to save preferences");
        }
    }

    pub fn flush_on_quit(cx: &mut gpui::App) {
        cx.on_app_quit(|cx| {
            Self::flush(cx);
            async {}
        })
        .detach();
    }

    pub fn load_or_default() -> Self {
        match Self::path() {
            Some(path) => {
                let prefs = Self::load_from(&path);
                prefs.apply_to_core();
                prefs
            }
            None => {
                tracing::warn!("no config directory, using default preferences");
                Self::default()
            }
        }
    }

    /// The version this one replaced, once after an update.
    pub fn take_updated_from(cx: &mut gpui::App) -> Option<String> {
        let prefs = cx.default_global::<Self>();
        let updated_from = prefs.mark_version_seen()?;
        // Right away, so that "What's new" is offered in one run only.
        if let Err(e) = prefs.save() {
            tracing::warn!(?e, "failed to save preferences");
        }
        Some(updated_from)
    }

    fn mark_version_seen(&mut self) -> Option<String> {
        let current = crate::version::CURRENT;
        let seen = self.seen_version.replace(current.into())?;
        crate::version::is_newer(current, &seen).then_some(seen)
    }

    /// A corrupt preferences file must never stop the app from starting, so
    /// every failure here falls back to the defaults instead of propagating.
    fn load_from(path: &Path) -> Self {
        let data = match std::fs::read(path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::debug!(path = %path.display(), "no preferences file, using defaults");
                return Self::default();
            }
            Err(e) => {
                tracing::warn!(?e, path = %path.display(), "failed to read preferences.json");
                return Self::default();
            }
        };
        let prefs = match serde_json::from_slice::<Self>(&data) {
            Ok(prefs) => Self {
                seen_version: prefs
                    .seen_version
                    .or_else(|| Some(LAST_UNMARKED_VERSION.into())),
                ..prefs
            },
            // No `seen_version` here: it would save over the file the user may still repair.
            Err(e) => {
                tracing::warn!(?e, "invalid preferences.json, using defaults");
                Self {
                    is_agents_shown: true,
                    is_files_shown_on_open: true,
                    ..Self::default()
                }
            }
        };
        Self {
            update_checks: update_checks_in(&data),
            is_touch_id_enabled: is_flag_set_in(&data, "is_touch_id_enabled"),
            ..prefs
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "could not find the config directory",
            )
        })?;
        self.save_to(&path)
    }

    fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        // Written beside the file and moved over it, so a crash in the
        // middle of the write cannot leave half a file.
        let unfinished = path.with_extension("json.new");
        std::fs::write(&unfinished, json)?;
        std::fs::rename(&unfinished, path)
    }

    /// `None` when the OS gives no config directory, as in some sandboxes.
    pub fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("Flint").join("preferences.json"))
    }

    /// The settings as a file for another computer, without `LOCAL_ONLY`.
    pub fn export_json(&self) -> serde_json::Result<Vec<u8>> {
        let mut file = serde_json::to_value(self)?;
        if let Some(fields) = file.as_object_mut() {
            for key in LOCAL_ONLY {
                fields.remove(key);
            }
        }
        serde_json::to_vec_pretty(&file)
    }

    /// The settings of an exported file, read like the file at startup, with
    /// `LOCAL_ONLY` kept from `current`.
    pub fn import_json(current: &Self, data: &[u8]) -> anyhow::Result<Self> {
        let file: serde_json::Value = serde_json::from_slice(data)?;
        let known = serde_json::to_value(Self::default())?;
        let is_settings = file.as_object().is_some_and(|fields| {
            fields
                .keys()
                .any(|key| known.get(key).is_some() && !LOCAL_ONLY.contains(&key.as_str()))
        });
        anyhow::ensure!(is_settings, key!("this is not a flint settings file"));
        let imported: Self = serde_json::from_value(file)?;
        Ok(Self {
            update_checks: current.update_checks,
            is_touch_id_enabled: current.is_touch_id_enabled,
            remember_unlock: current.remember_unlock,
            lock_after: current.lock_after,
            is_locked_on_sleep: current.is_locked_on_sleep,
            folder_bookmarks: current.folder_bookmarks.clone(),
            window_placement: current.window_placement.clone(),
            pinned_hosts: current.pinned_hosts.clone(),
            open_sidebar_groups: current.open_sidebar_groups.clone(),
            device_id: current.device_id,
            applied_settings_version: current.applied_settings_version,
            is_settings_auto_applied: current.is_settings_auto_applied,
            is_session_recording: current.is_session_recording,
            session_log_folder: current.session_log_folder.clone(),
            ssh_agent: current.ssh_agent.clone(),
            seen_version: current.seen_version.clone(),
            skipped_version: current.skipped_version.clone(),
            ..imported
        })
    }
}

/// Fields that belong to this computer and its vault, never exported or imported.
const LOCAL_ONLY: [&str; 17] = [
    "folder_bookmarks",
    "window_placement",
    "update_checks",
    "is_touch_id_enabled",
    "remember_unlock",
    "lock_after",
    "is_locked_on_sleep",
    "pinned_hosts",
    "open_sidebar_groups",
    "device_id",
    "applied_settings_version",
    "is_settings_auto_applied",
    "is_session_recording",
    "session_log_folder",
    "ssh_agent",
    "seen_version",
    "skipped_version",
];

/// `id` takes the place of `onto`: dragged down it lands after `onto`, up before it.
fn move_pin(pins: &mut Vec<uuid::Uuid>, id: uuid::Uuid, onto: uuid::Uuid) {
    let (Some(from), Some(to)) = (
        pins.iter().position(|pin| *pin == id),
        pins.iter().position(|pin| *pin == onto),
    ) else {
        return;
    };
    let pin = pins.remove(from);
    pins.insert(to, pin);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_bookmarked_once_and_per_host() {
        let (a, b) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
        let mut bookmarks = FolderBookmarks::default();
        assert!(bookmarks.toggle(FolderOwner::Host(a), "/etc"));
        assert!(bookmarks.contains(FolderOwner::Host(a), "/etc/"));
        assert!(!bookmarks.contains(FolderOwner::Host(b), "/etc"));
        assert!(!bookmarks.contains(FolderOwner::ThisComputer, "/etc"));
        // The same folder again removes it, and the host's empty list with it.
        assert!(bookmarks.toggle(FolderOwner::Host(a), "/etc/"));
        assert_eq!(bookmarks, FolderBookmarks::default());
    }

    #[test]
    fn a_full_list_of_bookmarks_still_lets_one_go() {
        let owner = FolderOwner::ThisComputer;
        let mut bookmarks = FolderBookmarks::default();
        for n in 0..MAX_FOLDER_BOOKMARKS {
            assert!(bookmarks.toggle(owner, &format!("/{n}")));
        }
        assert!(!bookmarks.toggle(owner, "/more"));
        assert_eq!(bookmarks.of(owner).len(), MAX_FOLDER_BOOKMARKS);
        assert!(bookmarks.toggle(owner, "/7"));
        assert!(bookmarks.toggle(owner, "/more"));
    }

    #[test]
    fn bookmarks_and_window_placement_load_and_never_travel() {
        let id = uuid::Uuid::from_u128(7);
        let mut prefs = Preferences::default();
        prefs
            .folder_bookmarks
            .toggle(FolderOwner::Host(id), "/srv/secret");
        prefs.window_placement = serde_json::from_str(
            r#"{"x": 1.0, "y": 2.0, "width": 1000.0, "height": 700.0, "state": "maximized"}"#,
        )
        .unwrap();
        assert!(prefs.window_placement.get().is_some());

        let file = serde_json::to_vec(&prefs).unwrap();
        let read: Preferences = serde_json::from_slice(&file).unwrap();
        assert_eq!(read.folder_bookmarks, prefs.folder_bookmarks);
        assert_eq!(read.window_placement, prefs.window_placement);

        let exported = String::from_utf8(prefs.export_json().unwrap()).unwrap();
        assert!(!exported.contains("secret") && !exported.contains(&id.to_string()));
        assert!(!exported.contains("window_placement"));
        // An imported file does not touch those of this computer.
        let imported = Preferences::import_json(&prefs, &file).unwrap();
        assert_eq!(imported.folder_bookmarks, prefs.folder_bookmarks);

        // A file from before, and one with values that make no sense.
        let old: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(old.folder_bookmarks, FolderBookmarks::default());
        let broken = r#"{"folder_bookmarks": {"hosts": 3}, "window_placement": {"x": "left"}}"#;
        let broken: Preferences = serde_json::from_str(broken).unwrap();
        assert_eq!(broken.folder_bookmarks, FolderBookmarks::default());
        assert!(broken.window_placement.get().is_none());
    }

    #[test]
    fn theme_preference_uses_snake_case_on_the_wire() {
        for (pref, wire) in [
            (ThemePreference::Dark, "\"dark\""),
            (ThemePreference::Light, "\"light\""),
            (ThemePreference::System, "\"system\""),
        ] {
            assert_eq!(serde_json::to_string(&pref).unwrap(), wire);
            assert_eq!(serde_json::from_str::<ThemePreference>(wire).unwrap(), pref);
        }
    }

    #[test]
    fn missing_app_icon_loads_as_auto() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.app_icon, AppIcon::Auto);
    }

    #[test]
    fn missing_and_unknown_fields_fall_back_to_dark() {
        let empty: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.theme, ThemePreference::Dark);

        let future: Preferences =
            serde_json::from_str(r#"{"theme":"light","future_field":42}"#).unwrap();
        assert_eq!(future.theme, ThemePreference::Light);
    }

    #[test]
    fn appearance_extras_default_on_and_load_from_old_files() {
        let fresh = Preferences::default();
        assert_eq!(fresh.pane_transparency, PaneTransparency::default());
        assert!(!fresh.pane_transparency.is_any_set());

        // `is_soft_sidebar_edge` is a removed key; old files must still load.
        let old: Preferences = serde_json::from_str(
            r#"{"theme":"light","translucency":40,"is_soft_sidebar_edge":false}"#,
        )
        .unwrap();
        assert_eq!(old.translucency, 40);
        assert_eq!(old.pane_transparency, PaneTransparency::default());

        let old_default: Preferences = serde_json::from_str(
            r#"{"pane_translucency":{"sidebar":100,"content":100,"side_panel":100,"terminal":100}}"#,
        )
        .unwrap();
        assert_eq!(old_default.pane_transparency, PaneTransparency::default());

        let partial: Preferences = serde_json::from_str(
            r#"{"pane_transparency":{"sidebar":25,"terminal":"x","content":400}}"#,
        )
        .unwrap();
        assert_eq!(partial.pane_transparency.sidebar, Some(25));
        assert_eq!(partial.pane_transparency.content, None);
        assert_eq!(partial.pane_transparency.terminal, None);
        assert!(partial.pane_transparency.is_any_set());

        let broken: Preferences = serde_json::from_str(r#"{"pane_transparency":7}"#).unwrap();
        assert_eq!(broken.pane_transparency, PaneTransparency::default());

        let mut set = PaneTransparency::default();
        set.set(Pane::Content, 200);
        assert_eq!(set.content, Some(MAX_PANE_TRANSPARENCY));
    }

    #[test]
    fn suggestions_default_to_on_and_round_trip() {
        assert!(Preferences::default().is_suggestions_enabled);
        // A file from before the field existed must not turn suggestions off.
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(old.is_suggestions_enabled);

        let off = Preferences {
            is_suggestions_enabled: false,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&off).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert!(!back.is_suggestions_enabled);
    }

    #[test]
    fn the_update_answer_starts_unset_and_round_trips() {
        assert_eq!(Preferences::default().update_checks, None);
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.update_checks, None);

        for answer in [UpdateChecks::OnStart, UpdateChecks::Manual] {
            let prefs = Preferences {
                update_checks: Some(answer),
                ..Preferences::default()
            };
            let json = serde_json::to_string(&prefs).unwrap();
            assert_eq!(update_checks_in(json.as_bytes()), Some(answer), "{json}");
        }
        assert_eq!(
            serde_json::to_string(&UpdateChecks::OnStart).unwrap(),
            r#""on_start""#
        );
        assert_eq!(
            serde_json::to_string(&UpdateChecks::Manual).unwrap(),
            r#""manual""#
        );
    }

    #[test]
    fn a_file_from_0_1_counts_only_a_turned_off_check_as_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let load = |text: &str| {
            std::fs::write(&path, text).unwrap();
            Preferences::load_from(&path).update_checks
        };

        assert_eq!(
            load(r#"{"theme":"light","is_update_check_enabled":false}"#),
            Some(UpdateChecks::Manual)
        );
        assert_eq!(
            load(r#"{"theme":"light","is_update_check_enabled":true}"#),
            None
        );
        assert_eq!(load(r#"{"theme":"light"}"#), None);
        // An answer given in this build wins over the old key.
        assert_eq!(
            load(r#"{"update_checks":"on_start","is_update_check_enabled":false}"#),
            Some(UpdateChecks::OnStart)
        );
    }

    #[test]
    fn the_update_answer_stays_when_the_rest_of_the_file_does_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let load = |text: &str| {
            std::fs::write(&path, text).unwrap();
            Preferences::load_from(&path)
        };

        // A value written by a newer build.
        let manual = load(r#"{"terminal_scheme":"from-the-future","update_checks":"manual"}"#);
        assert_eq!(manual.update_checks, Some(UpdateChecks::Manual));
        assert_eq!(manual.terminal_font_size, DEFAULT_TERMINAL_FONT_SIZE);

        assert_eq!(
            load(r#"{"terminal_scheme":7,"is_update_check_enabled":false}"#).update_checks,
            Some(UpdateChecks::Manual)
        );
        assert_eq!(
            load(r#"{"terminal_scheme":7,"update_checks":"on_start"}"#).update_checks,
            Some(UpdateChecks::OnStart)
        );
        assert_eq!(
            load(r#"{"terminal_scheme":"from-the-future"}"#).update_checks,
            None
        );
        assert_eq!(load("not json").update_checks, None);
    }

    #[test]
    fn an_unknown_scheme_keeps_the_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::fs::write(
            &path,
            r#"{"theme":"light","terminal_scheme":"from-the-future","terminal_font":"menlo","update_checks":"weekly","is_touch_id_enabled":true}"#,
        )
        .unwrap();
        let prefs = Preferences::load_from(&path);
        assert_eq!(prefs.theme, ThemePreference::Light);
        assert_eq!(prefs.terminal_scheme, TerminalScheme::FollowTheme);
        assert_eq!(prefs.terminal_font, TerminalFont::Menlo);
        assert!(prefs.is_touch_id_enabled);
    }

    #[test]
    fn touch_id_stays_when_the_rest_of_the_file_does_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::fs::write(
            &path,
            r#"{"terminal_font_size":"big","is_touch_id_enabled":true}"#,
        )
        .unwrap();
        assert!(Preferences::load_from(&path).is_touch_id_enabled);
    }

    #[test]
    fn saving_replaces_the_file_and_leaves_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Flint").join("preferences.json");
        let manual = Preferences {
            update_checks: Some(UpdateChecks::Manual),
            ..Preferences::default()
        };

        Preferences::default().save_to(&path).unwrap();
        manual.save_to(&path).unwrap();

        assert_eq!(
            Preferences::load_from(&path).update_checks,
            Some(UpdateChecks::Manual)
        );
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[test]
    fn option_meta_defaults_to_off_and_round_trips() {
        assert!(!Preferences::default().is_option_meta);
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(!old.is_option_meta);

        let on = Preferences {
            is_option_meta: true,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&on).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert!(back.is_option_meta);
    }

    #[test]
    fn session_layout_defaults_when_missing_and_round_trips() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.terminal_position, TerminalPosition::Below);
        assert!(!old.is_second_pane_shown);

        let changed = Preferences {
            terminal_position: TerminalPosition::Beside,
            is_second_pane_shown: true,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&changed).unwrap();
        assert!(json.contains(r#""terminal_position":"beside""#), "{json}");
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.terminal_position, TerminalPosition::Beside);
        assert!(back.is_second_pane_shown);
    }

    #[test]
    fn the_termius_layout_is_off_when_missing_and_round_trips() {
        let mut prefs: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(!prefs.is_termius_layout());
        assert!(prefs.is_files_shown_on_open);
        assert!(!Preferences::default().is_files_shown_on_open);

        prefs.set_termius_layout(true);
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains(r#""tabs_placement":"top""#), "{json}");
        let mut back: Preferences = serde_json::from_str(&json).unwrap();
        assert!(back.is_termius_layout());
        back.set_termius_layout(false);
        assert_eq!(back.tabs_placement, TabsPlacement::Sidebar);
        assert_eq!(back.host_list_style, HostListStyle::Rows);
    }

    #[test]
    fn sidebar_is_shown_when_missing_and_round_trips() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(old.is_sidebar_shown);

        let hidden = Preferences {
            is_sidebar_shown: false,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&hidden).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert!(!back.is_sidebar_shown);
    }

    #[test]
    fn sidebar_options_default_when_missing_and_round_trip() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(old.pinned_hosts.is_empty());
        assert!(old.is_recent_hosts_shown);
        assert_eq!(old.recent_hosts_limit, 6);
        assert_eq!(old.host_subtitle, HostSubtitle::LastOpened);
        assert!(!old.is_sidebar_compact);
        assert!(old.is_sidebar_icons_colored);
        assert!(old.is_sidebar_groups_shown);
        assert!(old.is_sidebar_pinned_shown);
        assert!(old.is_feedback_button_shown);

        let pinned = uuid::Uuid::new_v4();
        let changed = Preferences {
            pinned_hosts: vec![pinned],
            is_recent_hosts_shown: false,
            recent_hosts_limit: 10,
            host_subtitle: HostSubtitle::UserAtHost,
            is_sidebar_compact: true,
            is_sidebar_icons_colored: false,
            is_feedback_button_shown: false,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&changed).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pinned_hosts, vec![pinned]);
        assert!(!back.is_recent_hosts_shown);
        assert_eq!(back.recent_hosts_limit, 10);
        assert_eq!(back.host_subtitle, HostSubtitle::UserAtHost);
        assert!(back.is_sidebar_compact);
        assert!(!back.is_sidebar_icons_colored);
        assert!(!back.is_feedback_button_shown);
    }

    #[test]
    fn the_sidebar_layout_round_trips_through_the_preferences() {
        let layout = SidebarLayout {
            pinned: vec![uuid::Uuid::new_v4(), uuid::Uuid::new_v4()],
            is_pinned_shown: false,
            is_recent_shown: false,
            is_groups_shown: false,
            recent_limit: 10,
        };
        let mut prefs = Preferences::default();
        prefs.set_sidebar_layout(&layout);
        assert_eq!(prefs.sidebar_layout(), layout);

        prefs.set_sidebar_layout(&SidebarLayout {
            recent_limit: 7,
            ..layout
        });
        assert_eq!(prefs.recent_hosts_limit, DEFAULT_RECENT_HOSTS_LIMIT);
    }

    #[test]
    fn panel_sections_are_shown_when_missing_and_round_trip() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(old.hidden_panel_sections.is_empty());

        let changed = Preferences {
            hidden_panel_sections: vec![PanelSection::Disks, PanelSection::Snippets],
            ..Preferences::default()
        };
        let json = serde_json::to_string(&changed).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.hidden_panel_sections, changed.hidden_panel_sections);

        let unknown: Preferences =
            serde_json::from_str(r#"{"theme":"light","hidden_panel_sections":["later"]}"#).unwrap();
        assert_eq!(unknown.theme, ThemePreference::Light);
        assert!(unknown.hidden_panel_sections.is_empty());
    }

    #[test]
    fn who_already_uses_flint_keeps_the_agents_and_a_new_user_starts_without() {
        assert!(!Preferences::default().is_agents_shown);
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(old.is_agents_shown);
        assert!(old.is_local_terminal_shown);
        assert!(!old.is_old_servers_shown && !old.is_x11_shown);
        let imported = Preferences::import_json(&Preferences::default(), br#"{"theme":"light"}"#);
        assert!(imported.unwrap().is_agents_shown);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        assert!(!Preferences::load_from(&path).is_agents_shown);
        std::fs::write(&path, r#"{"terminal_font_size":"big"}"#).unwrap();
        assert!(Preferences::load_from(&path).is_agents_shown);

        Preferences::default().save_to(&path).unwrap();
        assert!(!Preferences::load_from(&path).is_agents_shown);
    }

    #[test]
    fn a_used_feature_is_switched_and_saved() {
        let new_user = Preferences::default();
        let is_on = USED_FEATURES.each_ref().map(|f| (f.is_shown)(&new_user));
        assert_eq!(is_on, [true, true, true, false, false, false]);

        for feature in &USED_FEATURES {
            for is_shown in [false, true] {
                let mut prefs = Preferences::default();
                (feature.set_shown)(&mut prefs, is_shown);
                let file = prefs.export_json().unwrap();
                let back = Preferences::import_json(&new_user, &file).unwrap();
                assert_eq!((feature.is_shown)(&back), is_shown, "{}", feature.title);
            }
        }
    }

    #[test]
    fn server_load_is_all_four_metrics() {
        let load = &USED_FEATURES[1];
        let mut prefs = Preferences {
            hidden_panel_sections: vec![PanelSection::Cpu, PanelSection::Snippets],
            ..Preferences::default()
        };
        assert!((load.is_shown)(&prefs));
        (load.set_shown)(&mut prefs, false);
        assert!(!(load.is_shown)(&prefs));
        assert_eq!(prefs.hidden_panel_sections.len(), 5);
        (load.set_shown)(&mut prefs, true);
        assert_eq!(prefs.hidden_panel_sections, [PanelSection::Snippets]);
    }

    #[test]
    fn the_file_sort_survives_a_save_and_a_bad_value_falls_back() {
        let prefs = Preferences {
            file_sort: (FileSortKey::Size, FileSortDir::Desc),
            ..Preferences::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.file_sort, (FileSortKey::Size, FileSortDir::Desc));
        let unknown: Preferences =
            serde_json::from_str(r#"{"file_sort": ["colour", "up"]}"#).unwrap();
        assert_eq!(unknown.file_sort, Default::default());
    }

    #[test]
    fn a_dragged_pin_takes_the_place_of_the_one_it_is_dropped_on() {
        let [a, b, c] = [(); 3].map(|_| uuid::Uuid::new_v4());
        let mut pins = vec![a, b, c];
        move_pin(&mut pins, a, c);
        assert_eq!(pins, vec![b, c, a]);
        move_pin(&mut pins, a, b);
        assert_eq!(pins, vec![a, b, c]);
        move_pin(&mut pins, b, uuid::Uuid::new_v4());
        assert_eq!(pins, vec![a, b, c]);
    }

    #[test]
    fn an_unknown_subtitle_or_bad_pin_keeps_the_other_settings() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"theme":"light","host_subtitle":"later","pinned_hosts":["nope"],"recent_hosts_limit":-1}"#,
        )
        .unwrap();
        assert_eq!(prefs.theme, ThemePreference::Light);
        assert_eq!(prefs.recent_hosts_limit, 0);
        assert_eq!(prefs.host_subtitle, HostSubtitle::LastOpened);
        assert!(prefs.pinned_hosts.is_empty());
    }

    #[test]
    fn shortcuts_round_trip_and_drop_invalid_chords() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(old.shortcuts.is_empty());

        let mut changed = Preferences::default();
        changed
            .shortcuts
            .insert("app.lock".into(), Some("cmd-shift-l".into()));
        changed.shortcuts.insert("app.quit".into(), None);
        let json = serde_json::to_string(&changed).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.shortcuts, changed.shortcuts);

        let edited: Preferences = serde_json::from_str(
            r#"{"shortcuts":{"app.lock":"hyper-x","app.quit":"ctrl-q x","app.settings":null,"future.id":"f3"}}"#,
        )
        .unwrap();
        assert_eq!(edited.shortcuts.get("app.lock"), None);
        assert_eq!(edited.shortcuts.get("app.quit"), None);
        assert_eq!(edited.shortcuts.get("app.settings"), Some(&None));
        // Unknown ids are kept, so a newer build's shortcuts survive.
        assert_eq!(edited.shortcuts.get("future.id"), Some(&Some("f3".into())));

        // A map that is not a map falls back to no overrides, not to defaults for the file.
        let broken: Preferences =
            serde_json::from_str(r#"{"theme":"light","shortcuts":[1]}"#).unwrap();
        assert!(broken.shortcuts.is_empty());
        assert_eq!(broken.theme, ThemePreference::Light);
    }

    #[test]
    fn one_bad_shortcut_keeps_the_others() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"shortcuts":{"app.lock":"cmd-shift-l","app.quit":5,"app.settings":null}}"#,
        )
        .unwrap();
        assert_eq!(prefs.shortcuts.len(), 2);
        assert_eq!(
            prefs.shortcuts.get("app.lock"),
            Some(&Some("cmd-shift-l".into()))
        );
        assert_eq!(prefs.shortcuts.get("app.settings"), Some(&None));
    }

    #[test]
    fn editor_settings_default_when_missing_and_round_trip() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.editor_command, DEFAULT_EDITOR_COMMAND);
        assert!(!old.is_editor_default_open);

        let changed = Preferences {
            editor_command: "sudoedit {path}".to_string(),
            is_editor_default_open: true,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&changed).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.editor_command, "sudoedit {path}");
        assert!(back.is_editor_default_open);
    }

    #[test]
    fn terminal_settings_default_when_missing_and_round_trip() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.terminal_font_size, DEFAULT_TERMINAL_FONT_SIZE);
        assert_eq!(old.terminal_font, TerminalFont::CascadiaCode);
        assert_eq!(old.terminal_scheme, TerminalScheme::FollowTheme);
        assert_eq!(old.ui_scale, None);

        let changed = Preferences {
            terminal_font_size: 17.0,
            ui_scale: Some(1.25),
            terminal_font: TerminalFont::JetBrainsMono,
            terminal_scheme: TerminalScheme::TokyoNight,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&changed).unwrap();
        assert!(
            json.contains(r#""terminal_font":"jet_brains_mono""#),
            "{json}"
        );
        assert!(
            json.contains(r#""terminal_scheme":"tokyo_night""#),
            "{json}"
        );
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.terminal_font_size, 17.0);
        assert_eq!(back.terminal_font, TerminalFont::JetBrainsMono);
        assert_eq!(back.terminal_scheme, TerminalScheme::TokyoNight);
        assert_eq!(back.ui_scale, Some(1.25));
    }

    #[test]
    fn interface_font_settings_default_clamp_and_load_from_old_files() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.ui_font_family, None);
        assert_eq!(old.mono_font_family, None);
        assert_eq!(old.ui_font_size, DEFAULT_UI_FONT_SIZE);

        let set: Preferences = serde_json::from_str(
            r#"{"ui_font_family":"Inter","mono_font_family":"Menlo","ui_font_size":16}"#,
        )
        .unwrap();
        assert_eq!(set.ui_font_family.as_deref(), Some("Inter"));
        assert_eq!(set.mono_font_family.as_deref(), Some("Menlo"));
        assert_eq!(set.ui_font_size, 16.0);

        assert_eq!(clamp_ui_font_size(14.0), 14.0);
        assert_eq!(clamp_ui_font_size(2.0), MIN_UI_FONT_SIZE);
        assert_eq!(clamp_ui_font_size(99.0), MAX_UI_FONT_SIZE);
        assert_eq!(clamp_ui_font_size(f32::NAN), DEFAULT_UI_FONT_SIZE);
    }

    #[test]
    fn new_terminal_settings_default_to_old_behaviour_and_clamp() {
        let old: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(old.terminal_font_family, None);
        assert_eq!(old.terminal_cursor_shape, TerminalCursorShape::Block);
        assert!(!old.is_terminal_cursor_blinking);
        assert_eq!(old.terminal_line_height, 1.3);
        assert_eq!(old.terminal_scrollback_lines, 10_000);
        assert_eq!(old.terminal_padding, 12.);
        assert_eq!(old.terminal_bell, TerminalBell::Off);
        assert_eq!(old.terminal_keepalive_secs, 20);
        assert_eq!(old.ssh_agent, None);
        assert!(!old.is_session_recording && !Preferences::default().is_session_recording);
        assert_eq!(old.session_log_folder, None);

        let edited: Preferences = serde_json::from_str(
            r#"{"theme":"light","terminal_cursor_shape":"later","terminal_line_height":9,"terminal_padding":-5,"terminal_scrollback_lines":7,"terminal_keepalive_secs":99999}"#,
        )
        .unwrap();
        assert_eq!(edited.theme, ThemePreference::Light);
        assert_eq!(edited.terminal_cursor_shape, TerminalCursorShape::Block);
        assert_eq!(clamp_terminal_line_height(edited.terminal_line_height), 1.6);
        assert_eq!(clamp_terminal_line_height(f32::NAN), 1.3);
        assert_eq!(clamp_terminal_padding(edited.terminal_padding), 0.);
        assert_eq!(edited.clamped_scrollback_lines(), 1_000);
        assert_eq!(edited.clamped_keepalive_secs(), 600);
    }

    #[test]
    fn a_broken_highlight_rule_is_skipped_and_the_rest_is_kept() {
        let long = "a".repeat(201);
        let file = format!(
            r#"{{"theme":"light","terminal_highlights":[
                {{"pattern":"error","color":"red"}}, {{"pattern":"ok","color":"later"}},
                {{"pattern":"ok"}}, {{"pattern":"","color":"red"}}, 7, null,
                {{"pattern":"{long}","color":"red"}}, {{"pattern":"done","color":"cyan"}}]}}"#
        );
        let prefs: Preferences = serde_json::from_str(&file).unwrap();
        assert_eq!(prefs.theme, ThemePreference::Light);
        let patterns = |prefs: &Preferences| {
            let rules = prefs.terminal_highlights.iter();
            rules.map(|rule| rule.pattern.clone()).collect::<Vec<_>>()
        };
        assert_eq!(patterns(&prefs), ["error", "done"]);

        let json = serde_json::to_string(&prefs).unwrap();
        let back: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(back.terminal_highlights, prefs.terminal_highlights);

        let not_a_list = r#"{"theme":"light","terminal_highlights":"error"}"#;
        let prefs: Preferences = serde_json::from_str(not_a_list).unwrap();
        assert_eq!(prefs.theme, ThemePreference::Light);
        assert!(prefs.terminal_highlights.is_empty());

        let rule = r#"{"pattern":"x","color":"red"}"#;
        let many = format!(r#"{{"terminal_highlights":[{}]}}"#, [rule; 21].join(","));
        let prefs: Preferences = serde_json::from_str(&many).unwrap();
        assert_eq!(prefs.terminal_highlights.len(), MAX_RULES);
    }

    #[test]
    fn terminal_font_size_is_clamped_to_a_usable_range() {
        assert_eq!(clamp_terminal_font_size(14.0), 14.0);
        assert_eq!(clamp_terminal_font_size(0.0), MIN_TERMINAL_FONT_SIZE);
        assert_eq!(clamp_terminal_font_size(-3.0), MIN_TERMINAL_FONT_SIZE);
        assert_eq!(clamp_terminal_font_size(900.0), MAX_TERMINAL_FONT_SIZE);
        assert_eq!(
            clamp_terminal_font_size(f32::NAN),
            DEFAULT_TERMINAL_FONT_SIZE
        );
        assert_eq!(
            clamp_terminal_font_size(f32::INFINITY),
            DEFAULT_TERMINAL_FONT_SIZE
        );
    }

    #[test]
    fn panel_width_is_clamped() {
        assert_eq!(clamp_sidebar_width(300.), 300.);
        assert_eq!(clamp_sidebar_width(10.), MIN_SIDEBAR_WIDTH);
        assert_eq!(clamp_sidebar_width(9e9), MAX_SIDEBAR_WIDTH);
        assert_eq!(
            clamp_sidebar_width(f32::NAN),
            crate::theme::default_sidebar_width()
        );
        assert_eq!(clamp_server_panel_width(0.), MIN_SERVER_PANEL_WIDTH);
        assert_eq!(
            clamp_server_panel_width(f32::INFINITY),
            default_server_panel_width()
        );
        let empty: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.sidebar_width, None);
        assert!(!empty.is_inspector_shown);
        assert_eq!(empty.server_panel_width, default_server_panel_width());
    }

    #[test]
    fn every_terminal_scheme_is_listed_once() {
        for (ix, scheme) in TerminalScheme::ALL.iter().enumerate() {
            assert!(
                !TerminalScheme::ALL[..ix].contains(scheme),
                "{scheme:?} listed twice"
            );
        }
    }

    #[test]
    fn load_from_survives_a_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::fs::write(&path, "not json at all").unwrap();
        assert_eq!(Preferences::load_from(&path).theme, ThemePreference::Dark);
    }

    #[test]
    fn load_from_reads_a_written_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::fs::write(&path, r#"{"theme":"system"}"#).unwrap();
        assert_eq!(Preferences::load_from(&path).theme, ThemePreference::System);
    }

    #[test]
    fn an_update_is_told_once_and_only_after_a_file_that_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let seen = |text: &str| {
            std::fs::write(&path, text).unwrap();
            Preferences::load_from(&path).seen_version
        };
        assert_eq!(seen("{}").as_deref(), Some("0.2.8"));
        assert_eq!(
            seen(r#"{"seen_version":"0.1.0"}"#).as_deref(),
            Some("0.1.0")
        );
        assert_eq!(seen("not json"), None);
        assert_eq!(seen(r#"{"terminal_font_size":"big"}"#), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(Preferences::load_from(&path).seen_version, None);

        let mark = |seen: Option<&str>| {
            let mut prefs = Preferences {
                seen_version: seen.map(Into::into),
                ..Preferences::default()
            };
            let updated_from = prefs.mark_version_seen();
            assert_eq!(prefs.seen_version.as_deref(), Some(crate::version::CURRENT));
            assert_eq!(prefs.mark_version_seen(), None);
            updated_from
        };
        assert_eq!(mark(Some("0.0.1")).as_deref(), Some("0.0.1"));
        // An older version was started again, a new user, a value that is no version.
        assert_eq!(mark(Some("9999.0.0")), None);
        assert_eq!(mark(None), None);
        assert_eq!(mark(Some("x")), None);
    }

    #[test]
    fn export_leaves_out_account_and_vault_state() {
        let prefs = Preferences {
            is_touch_id_enabled: true,
            pinned_hosts: vec![uuid::Uuid::nil()],
            device_id: Some(uuid::Uuid::new_v4()),
            applied_settings_version: Some(uuid::Uuid::new_v4()),
            is_settings_auto_applied: true,
            ..Preferences::default()
        };
        let file: serde_json::Value =
            serde_json::from_slice(&prefs.export_json().unwrap()).unwrap();
        for key in LOCAL_ONLY {
            assert!(file.get(key).is_none(), "{key} was exported");
        }
        assert!(file.get("theme").is_some());
    }

    #[test]
    fn import_keeps_local_state_and_clamps_like_loading() {
        let current = Preferences {
            is_touch_id_enabled: true,
            remember_unlock: RememberUnlock::Day,
            lock_after: LockAfter::FiveMinutes,
            is_locked_on_sleep: true,
            update_checks: Some(UpdateChecks::Manual),
            pinned_hosts: vec![uuid::Uuid::nil()],
            device_id: Some(uuid::Uuid::nil()),
            session_log_folder: Some("/mine".to_string()),
            ssh_agent: Some("mine".to_string()),
            seen_version: Some("0.3.0".to_string()),
            skipped_version: Some("0.4.0".to_string()),
            ..Preferences::default()
        };
        let file = br#"{
            "is_session_recording": true,
            "session_log_folder": "/theirs",
            "ssh_agent": "theirs",
            "seen_version": "0.1.0",
            "theme": "light",
            "translucency": 250,
            "terminal_scheme": "no-such-scheme",
            "is_touch_id_enabled": false,
            "remember_unlock": "never",
            "lock_after": "never",
            "is_locked_on_sleep": false,
            "update_checks": "on_start",
            "pinned_hosts": [],
            "device_id": "00000000-0000-0000-0000-000000000001"
        }"#;
        let imported = Preferences::import_json(&current, file).unwrap();
        assert_eq!(imported.theme, ThemePreference::Light);
        assert_eq!(imported.translucency, 100);
        assert_eq!(imported.terminal_scheme, TerminalScheme::default());
        assert!(imported.is_touch_id_enabled);
        assert_eq!(imported.remember_unlock, RememberUnlock::Day);
        assert_eq!(imported.lock_after, LockAfter::FiveMinutes);
        assert!(imported.is_locked_on_sleep);
        assert_eq!(imported.update_checks, Some(UpdateChecks::Manual));
        assert_eq!(imported.pinned_hosts, vec![uuid::Uuid::nil()]);
        assert_eq!(imported.device_id, Some(uuid::Uuid::nil()));
        assert!(!imported.is_session_recording);
        assert_eq!(imported.session_log_folder.as_deref(), Some("/mine"));
        assert_eq!(imported.ssh_agent.as_deref(), Some("mine"));
        assert_eq!(imported.seen_version, current.seen_version);
        assert_eq!(imported.skipped_version, current.skipped_version);
    }

    #[test]
    fn import_refuses_files_that_are_not_settings() {
        let current = Preferences::default();
        for file in [
            &b"not json"[..],
            b"[1, 2]",
            b"{}",
            br#"{"is_touch_id_enabled": true}"#,
        ] {
            assert!(Preferences::import_json(&current, file).is_err());
        }
    }
}
