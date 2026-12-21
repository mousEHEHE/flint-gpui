mod about;
mod appearance;
mod common;
mod keys;
mod proxy;
pub(crate) mod search;
mod shortcuts_pane;
mod snippets;
mod sync_pane;
mod teams_pane;
mod terminal;
mod vault_pane;
pub mod view;

pub(crate) use appearance::{
    apply_appearance, render_translucency, set_theme_preference, ui_scale_choices,
};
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
    Vault,
    Sync,
    Teams,
    Appearance,
    Terminal,
    Shortcuts,
    Keys,
    Snippets,
    Network,
    About,
}

impl SettingsSection {
    pub fn label(self) -> &'static str {
        match self {
            SettingsSection::Vault => "Vault",
            SettingsSection::Sync => "Sync",
            SettingsSection::Teams => "Teams",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::Terminal => "Terminal",
            SettingsSection::Shortcuts => "Shortcuts",
            SettingsSection::Keys => "SSH keys",
            SettingsSection::Snippets => "Snippets",
            SettingsSection::Network => "Proxy",
            SettingsSection::About => "About",
        }
    }

    pub fn icon(self) -> Icon {
        let name = match self {
            SettingsSection::Vault => return Icon::empty().path("icons/lock.svg"),
            SettingsSection::Sync => IconName::Globe,
            SettingsSection::Teams => IconName::User,
            SettingsSection::Appearance => IconName::Palette,
            SettingsSection::Terminal => IconName::PanelBottom,
            SettingsSection::Shortcuts => return Icon::empty().path("icons/keyboard.svg"),
            SettingsSection::Keys => return Icon::empty().path("icons/key-round.svg"),
            SettingsSection::Snippets => IconName::SquareTerminal,
            SettingsSection::Network => IconName::Network,
            SettingsSection::About => IconName::Info,
        };
        Icon::new(name)
    }

    pub fn all() -> &'static [SettingsSection] {
        &[
            SettingsSection::Vault,
            SettingsSection::Sync,
            SettingsSection::Teams,
            SettingsSection::Appearance,
            SettingsSection::Terminal,
            SettingsSection::Shortcuts,
            SettingsSection::Keys,
            SettingsSection::Snippets,
            SettingsSection::Network,
            SettingsSection::About,
        ]
    }
}
