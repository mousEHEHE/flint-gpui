mod about;
mod agents_pane;
mod appearance;
mod backup_form;
mod common;
mod files;
mod forwards;
mod highlight_words;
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

pub(crate) use appearance::{apply_appearance, set_theme_preference};
pub(crate) use common::back_button;
pub(crate) use proxy::rule_proxy;
pub(crate) use trash_pane::KEPT_NOTE;
pub use view::{SettingsView, SettingsViewEvent};

use crate::i18n::tr;
use crate::{key, trf};
use gpui::App;
use gpui_component::{Icon, IconName};

pub fn init(cx: &mut App) {
    view::init(cx);
}

/// "just now", "5 min ago", "2 h ago".
pub(crate) fn ago(since: std::time::Instant) -> String {
    let minutes = since.elapsed().as_secs() / 60;
    match minutes {
        0 => tr("just now").into(),
        1..=59 => trf!("{minutes} min ago", minutes = minutes),
        _ => trf!("{hours} h ago", hours = minutes / 60),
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
    Forwards,
    Snippets,
    Network,
    Agents,
    Trash,
    About,
}

/// The sections as the sidebar lists them, a line between the groups.
pub(crate) const SECTION_GROUPS: [&[SettingsSection]; 4] = [
    &[
        SettingsSection::Appearance,
        SettingsSection::SidebarPanels,
        SettingsSection::Terminal,
        SettingsSection::Files,
        SettingsSection::Shortcuts,
    ],
    &[
        SettingsSection::Security,
        SettingsSection::Sync,
        SettingsSection::Teams,
    ],
    &[
        SettingsSection::Keys,
        SettingsSection::Forwards,
        SettingsSection::Snippets,
        SettingsSection::Network,
        SettingsSection::Agents,
        SettingsSection::Trash,
    ],
    &[SettingsSection::About],
];

/// What the user keeps in the vault rather than sets. With the tabs on top these
/// pages are in the main sidebar, where Termius has them, not among the settings.
pub(crate) const VAULT_SECTIONS: [SettingsSection; 3] = [
    SettingsSection::Keys,
    SettingsSection::Forwards,
    SettingsSection::Snippets,
];

impl SettingsSection {
    pub fn is_in_main_sidebar(self, cx: &gpui::App) -> bool {
        crate::preferences::Preferences::is_tabs_on_top(cx) && VAULT_SECTIONS.contains(&self)
    }

    pub fn label(self) -> &'static str {
        tr(self.name())
    }

    /// The English name; the search finds a section by it in every language.
    pub(super) fn name(self) -> &'static str {
        match self {
            SettingsSection::Security => key!("Security"),
            SettingsSection::Sync => key!("Sync"),
            SettingsSection::Teams => key!("Teams"),
            SettingsSection::Appearance => key!("Appearance"),
            SettingsSection::SidebarPanels => key!("Sidebar & panels"),
            SettingsSection::Terminal => key!("Terminal"),
            SettingsSection::Files => key!("Files"),
            SettingsSection::Shortcuts => key!("Shortcuts"),
            SettingsSection::Keys => key!("SSH keys"),
            SettingsSection::Forwards => key!("Port forwarding"),
            SettingsSection::Snippets => key!("Snippets"),
            SettingsSection::Network => key!("Proxies"),
            SettingsSection::Agents => key!("AI agents"),
            SettingsSection::Trash => key!("Recently deleted"),
            SettingsSection::About => key!("About"),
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
            SettingsSection::Forwards => return Icon::empty().path("icons/route.svg"),
            SettingsSection::Snippets => IconName::SquareTerminal,
            SettingsSection::Network => IconName::Network,
            SettingsSection::Agents => return Icon::empty().path("icons/terminal.svg"),
            SettingsSection::Trash => return Icon::empty().path("icons/trash.svg"),
            SettingsSection::About => IconName::Info,
        };
        Icon::new(name)
    }
}
