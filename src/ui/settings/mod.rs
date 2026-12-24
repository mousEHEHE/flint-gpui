mod about;
mod appearance;
mod backup_form;
mod common;
mod files;
mod keys;
mod proxy;
pub(crate) mod search;
mod shortcuts_pane;
mod sidebar_panels;
mod snippets;
mod sync_pane;
mod teams_pane;
mod terminal;
mod theme_import;
mod trash_pane;
mod vault_pane;
pub mod view;

pub(crate) use appearance::{
    apply_appearance, render_translucency, set_theme_preference, ui_scale_choices,
};
pub(crate) use proxy::rule_proxy;
pub(crate) use terminal::{
    cursor_shape_choices, render_copy_on_select, render_terminal_font_select,
    render_terminal_font_size, render_terminal_preview,
};
pub(crate) use view::{terminal_font_select_state, InstalledTerminalFonts};
pub use view::{SettingsView, SettingsViewEvent};

use gpui::App;
use gpui_component::{Icon, IconName};

pub fn init(cx: &mut App) {
    view::init(cx);
}

/// "just now", "5 min ago", "2 h ago".
pub(crate) fn ago(since: std::time::Instant) -> String {
    let minutes = since.elapsed().as_secs() / 60;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        _ => format!("{} h ago", minutes / 60),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Appearance,
    SidebarPanels,
    Terminal,
    Files,
    Shortcuts,
    Security,
    Sync,
    Teams,
    Keys,
    Snippets,
    Network,
    Trash,
    About,
}

/// The sections as the sidebar lists them, each group under its label.
pub(crate) const SECTION_GROUPS: [(&str, &[SettingsSection]); 4] = [
    (
        "Settings",
        &[
            SettingsSection::Appearance,
            SettingsSection::SidebarPanels,
            SettingsSection::Terminal,
            SettingsSection::Files,
            SettingsSection::Shortcuts,
        ],
    ),
    (
        "Account",
        &[
            SettingsSection::Security,
            SettingsSection::Sync,
            SettingsSection::Teams,
        ],
    ),
    (
        "Library",
        &[
            SettingsSection::Keys,
            SettingsSection::Snippets,
            SettingsSection::Network,
            SettingsSection::Trash,
        ],
    ),
    ("", &[SettingsSection::About]),
];

impl SettingsSection {
    pub fn label(self) -> &'static str {
        match self {
            SettingsSection::Security => "Security",
            SettingsSection::Sync => "Sync",
            SettingsSection::Teams => "Teams",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::SidebarPanels => "Sidebar & panels",
            SettingsSection::Terminal => "Terminal",
            SettingsSection::Files => "Files",
            SettingsSection::Shortcuts => "Shortcuts",
            SettingsSection::Keys => "SSH keys",
            SettingsSection::Snippets => "Snippets",
            SettingsSection::Network => "Proxies",
            SettingsSection::Trash => "Recently deleted",
            SettingsSection::About => "About",
        }
    }

    pub fn icon(self) -> Icon {
        let name = match self {
            SettingsSection::Security => return Icon::empty().path("icons/lock.svg"),
            SettingsSection::Sync => IconName::Globe,
            SettingsSection::Teams => IconName::User,
            SettingsSection::Appearance => IconName::Palette,
            SettingsSection::SidebarPanels => IconName::PanelLeft,
            SettingsSection::Terminal => IconName::PanelBottom,
            SettingsSection::Files => IconName::Folder,
            SettingsSection::Shortcuts => return Icon::empty().path("icons/keyboard.svg"),
            SettingsSection::Keys => return Icon::empty().path("icons/key-round.svg"),
            SettingsSection::Snippets => IconName::SquareTerminal,
            SettingsSection::Network => IconName::Network,
            SettingsSection::Trash => return Icon::empty().path("icons/trash.svg"),
            SettingsSection::About => IconName::Info,
        };
        Icon::new(name)
    }
}
