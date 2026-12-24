//! What the search field above the settings sections finds.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::{App, Bounds, Pixels, ScrollHandle, Window};

use super::SettingsSection;
use SettingsSection::*;

pub(crate) const HIGHLIGHT_TIME: Duration = Duration::from_millis(1500);

/// The row a search result leads to. The sidebar and the settings view share
/// no entity, so the label travels here.
#[derive(Default)]
struct FoundRow {
    requested: Option<&'static str>,
    highlighted: Option<HighlightedRow>,
}

struct HighlightedRow {
    label: &'static str,
    until: Instant,
    scroll: ScrollHandle,
    is_scrolled_to: Cell<bool>,
}

impl gpui::Global for FoundRow {}

/// The next section to open shows this row.
pub(crate) fn request_row(label: &'static str, cx: &mut App) {
    cx.default_global::<FoundRow>().requested = Some(label);
}

pub(super) fn take_requested_row(cx: &mut App) -> Option<&'static str> {
    cx.default_global::<FoundRow>().requested.take()
}

pub(super) fn highlight_row(label: Option<&'static str>, scroll: ScrollHandle, cx: &mut App) {
    cx.default_global::<FoundRow>().highlighted = label.map(|label| HighlightedRow {
        label,
        until: Instant::now() + HIGHLIGHT_TIME,
        scroll,
        is_scrolled_to: Cell::new(false),
    });
}

/// Whether the row drawn at `bounds` is the found one. The first draw also
/// scrolls the page to it.
pub(super) fn reveal_found_row(
    label: &str,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &App,
) -> bool {
    let Some(row) = cx
        .try_global::<FoundRow>()
        .and_then(|found| found.highlighted.as_ref())
        .filter(|row| row.label == label && Instant::now() < row.until)
    else {
        return false;
    };
    if !row.is_scrolled_to.replace(true) {
        let shift = scroll_shift(bounds, row.scroll.bounds());
        if shift != Pixels::ZERO {
            let mut offset = row.scroll.offset();
            offset.y += shift;
            row.scroll.set_offset(offset);
            window.on_next_frame(|window, _| window.refresh());
        }
    }
    true
}

/// How far to move the page so the row sits in its middle; nothing for a row
/// already in full view. The page clamps the result to its ends.
fn scroll_shift(row: Bounds<Pixels>, page: Bounds<Pixels>) -> Pixels {
    if row.top() >= page.top() && row.bottom() <= page.bottom() {
        return Pixels::ZERO;
    }
    page.center().y - row.center().y
}

pub(crate) struct SearchEntry {
    pub section: SettingsSection,
    pub label: &'static str,
    keywords: &'static str,
    /// The row is under the page's "Advanced".
    is_advanced: bool,
}

const fn entry(
    section: SettingsSection,
    label: &'static str,
    keywords: &'static str,
) -> SearchEntry {
    SearchEntry {
        section,
        label,
        keywords,
        is_advanced: false,
    }
}

const fn advanced(
    section: SettingsSection,
    label: &'static str,
    keywords: &'static str,
) -> SearchEntry {
    SearchEntry {
        is_advanced: true,
        ..entry(section, label, keywords)
    }
}

/// Whether the row `label` is folded away until "Advanced" is open.
pub(super) fn is_advanced(section: SettingsSection, label: &str) -> bool {
    ENTRIES
        .iter()
        .any(|entry| entry.is_advanced && entry.section == section && entry.label == label)
}

// shortcut: hand-kept list of the rows on each page; add a line with each new row.
const ENTRIES: &[SearchEntry] = &[
    entry(Appearance, "Theme", "dark light system mode"),
    entry(
        Appearance,
        "Dark theme",
        "colors glass graphite midnight phosphor synthwave compact slate high contrast dracula \
         one tokyo night catppuccin mocha nord gruvbox solarized monokai github night owl ayu \
         rosé rose pine kanagawa",
    ),
    entry(
        Appearance,
        "Light theme",
        "colors glass paper catppuccin latte solarized github one",
    ),
    entry(Appearance, "App icon", "dock icon"),
    entry(
        Appearance,
        "Theme files",
        "themes folder export import duplicate edit share",
    ),
    entry(
        Appearance,
        "Translucency",
        "blur transparent opacity window",
    ),
    advanced(
        Appearance,
        "Adjust panes separately",
        "transparency translucency panes",
    ),
    entry(Appearance, "Interface size", "zoom scale ui"),
    entry(Appearance, "Interface font", "ui font family typeface"),
    entry(Appearance, "Interface font size", "text size"),
    advanced(
        Appearance,
        "Monospaced font",
        "data mono monospace addresses paths",
    ),
    entry(Appearance, "Reset all appearance settings", "defaults"),
    entry(SidebarPanels, "Show recent hosts", "sidebar recent"),
    entry(SidebarPanels, "Recent hosts", "sidebar recent count limit"),
    entry(
        SidebarPanels,
        "Next to a host's name",
        "sidebar subtitle address user",
    ),
    entry(SidebarPanels, "Compact rows", "sidebar density"),
    entry(
        SidebarPanels,
        "Coloured host icons",
        "sidebar colored distro",
    ),
    entry(SidebarPanels, "Show groups", "sidebar folders"),
    entry(SidebarPanels, "Show pinned", "sidebar starred favorites"),
    entry(
        SidebarPanels,
        "Show the feedback button",
        "sidebar feedback",
    ),
    entry(
        SidebarPanels,
        "CPU",
        "server panel section inspector processor load",
    ),
    entry(
        SidebarPanels,
        "Memory",
        "server panel section inspector ram swap",
    ),
    entry(
        SidebarPanels,
        "Network",
        "server panel section inspector traffic speed",
    ),
    entry(
        SidebarPanels,
        "Disks",
        "server panel section inspector storage space",
    ),
    entry(
        SidebarPanels,
        "System info",
        "server panel section inspector os kernel uptime",
    ),
    entry(
        SidebarPanels,
        "IP addresses",
        "server panel section inspector ip",
    ),
    entry(
        SidebarPanels,
        "Connection",
        "server panel section inspector ping",
    ),
    entry(
        SidebarPanels,
        "Snippets tab",
        "server panel section inspector commands",
    ),
    entry(
        SidebarPanels,
        "Reset all sidebar and panel settings",
        "defaults",
    ),
    entry(Terminal, "Font", "terminal font family monospace"),
    entry(Terminal, "Font size", "terminal zoom text size"),
    entry(Terminal, "Color scheme", "terminal colors palette colour"),
    entry(
        Terminal,
        "Suggest commands from history",
        "autocomplete suggestions",
    ),
    entry(Terminal, "Copy on select", "clipboard selection"),
    advanced(Terminal, "Use Option as Meta", "alt key meta"),
    advanced(Terminal, "Line height", "terminal row spacing leading"),
    advanced(Terminal, "Padding", "terminal margin space edges"),
    entry(
        Terminal,
        "Cursor shape",
        "terminal cursor block bar underline caret",
    ),
    entry(
        Terminal,
        "Blinking cursor",
        "terminal cursor blinking caret",
    ),
    entry(Terminal, "Bell", "terminal flash beep sound alert"),
    advanced(Terminal, "Scrollback", "terminal history lines buffer"),
    advanced(
        Terminal,
        "Keepalive",
        "terminal connection timeout ping idle",
    ),
    entry(Terminal, "Reset all terminal settings", "defaults"),
    entry(Files, "Editor command", "vim nano edit remote files"),
    entry(Files, "Common editors", "presets vim vi nvim nano"),
    entry(
        Files,
        "Open files in this editor on double-click and Enter",
        "editor default open",
    ),
    entry(Files, "Reset all file settings", "defaults"),
    entry(
        Shortcuts,
        "Keyboard shortcuts",
        "keys bindings keymap hotkeys",
    ),
    entry(Security, "Lock now", "lock vault"),
    entry(
        Security,
        "Unlock with Touch ID",
        "windows hello biometric fingerprint",
    ),
    entry(
        Security,
        "Lock after",
        "auto lock idle inactivity timeout minutes",
    ),
    entry(
        Security,
        "Lock when the computer sleeps",
        "auto lock sleep lid suspend",
    ),
    entry(
        Security,
        "Remember unlock",
        "stay unlocked password timeout",
    ),
    entry(Security, "Master password", "change password"),
    entry(Security, "Recovery phrase", "recovery words backup"),
    entry(
        Security,
        "Export to a file",
        "backup export vault hosts keys encrypted",
    ),
    entry(Security, "Delete vault", "erase remove reset"),
    entry(Sync, "Sign in with GitHub", "account login cloud"),
    entry(Sync, "Sync now", "status cloud"),
    entry(
        Sync,
        "Apply settings from other devices automatically",
        "auto preferences",
    ),
    entry(Sync, "Devices", "computers sign out"),
    entry(Sync, "Delete account", "remove account"),
    entry(Teams, "Create or join a team", "share invite members"),
    entry(Teams, "Team vaults", "shared hosts who sees it"),
    entry(Keys, "SSH keys", "private key identity"),
    entry(Keys, "Add key", "import generate paste private key"),
    #[cfg(unix)]
    entry(
        Keys,
        "SSH agent",
        "1password secretive bitwarden socket ssh_auth_sock forwarding",
    ),
    entry(Snippets, "Snippets", "commands scripts"),
    entry(Network, "Proxies", "socks http jump"),
    entry(Network, "Add proxy", "socks http"),
    entry(Network, "Default proxy", "routing"),
    entry(Network, "Use the default proxy for", "routing hosts"),
    entry(
        Trash,
        "Recently deleted",
        "trash bin restore undo recover lost host key snippet",
    ),
    entry(About, "Version", "release build"),
    entry(About, "License", "gpl"),
    entry(About, "Log file", "logs debug diagnostics"),
    entry(About, "Check for updates on start", "auto update"),
    entry(About, "Updates", "check now new version"),
    entry(
        About,
        "Settings file",
        "preferences json open reveal finder explorer",
    ),
    entry(
        About,
        "Export or import",
        "settings backup save restore load preferences",
    ),
    entry(About, "Help", "repository report issue diagnostics"),
];

/// Entries whose label, keywords or section name hold every word of `query`,
/// one with exactly that label first.
pub(crate) fn search(query: &str) -> Vec<&'static SearchEntry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<_> = ENTRIES
        .iter()
        .filter(|entry| {
            let text = format!(
                "{} {} {}",
                entry.label,
                entry.keywords,
                entry.section.label()
            )
            .to_lowercase();
            words.iter().all(|word| text.contains(word.as_str()))
        })
        .collect();
    let name = words.join(" ");
    found.sort_by_key(|entry| entry.label.to_lowercase() != name);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::PanelSection;
    use crate::theme::ThemeLibrary;
    use crate::ui::settings::SECTION_GROUPS;
    use gpui::{point, px, size};

    #[test]
    fn panel_blocks_and_built_in_themes_are_found_by_name() {
        for section in PanelSection::ALL {
            let first = search(section.label())[0];
            assert_eq!(first.label, section.label());
            assert!(first.section == SidebarPanels);
        }
        let library = ThemeLibrary::default();
        for is_light in [false, true] {
            let label = if is_light {
                "Light theme"
            } else {
                "Dark theme"
            };
            for theme in library.previews(is_light) {
                let is_found = search(&theme.name).iter().any(|e| e.label == label);
                assert!(is_found, "{} is not found", theme.name);
            }
        }
    }

    #[test]
    fn a_result_inside_advanced_opens_it() {
        let advanced = |section, query: &str| {
            let first = search(query)[0];
            assert!(first.section == section, "{query}");
            is_advanced(section, first.label)
        };
        for query in ["adjust panes separately", "data font"] {
            assert!(advanced(Appearance, query), "{query}");
        }
        for query in [
            "line height",
            "padding",
            "scrollback",
            "keepalive",
            "use option as meta",
        ] {
            assert!(advanced(Terminal, query), "{query}");
        }
        for query in ["translucency", "interface font", "interface size", "theme"] {
            assert!(!advanced(Appearance, query), "{query}");
        }
        assert!(!is_advanced(Appearance, "Padding"));
    }

    #[test]
    fn a_label_typed_in_full_comes_first() {
        assert!(search("snippets")[0].section == Snippets);
    }

    #[test]
    fn the_page_moves_only_for_a_row_out_of_view() {
        let area = |top: f32, height: f32| Bounds {
            origin: point(px(0.), px(top)),
            size: size(px(100.), px(height)),
        };
        let page = area(50., 400.);
        assert_eq!(scroll_shift(area(60., 40.), page), px(0.));
        assert_eq!(scroll_shift(area(430., 40.), page), px(-200.));
        assert_eq!(scroll_shift(area(-150., 40.), page), px(380.));
    }

    #[test]
    fn every_entry_is_in_a_listed_section_and_unique_there() {
        let mut seen = std::collections::HashSet::new();
        for entry in ENTRIES {
            assert!(
                SECTION_GROUPS
                    .iter()
                    .any(|(_, sections)| sections.contains(&entry.section)),
                "{} is in a section the settings do not list",
                entry.label
            );
            assert!(
                seen.insert((entry.section as usize, entry.label)),
                "{} is listed twice in {}",
                entry.label,
                entry.section.label()
            );
        }
    }

    #[test]
    fn search_matches_every_word_in_any_order() {
        let labels = |query| search(query).iter().map(|e| e.label).collect::<Vec<_>>();
        assert_eq!(labels("font size TERMINAL"), vec!["Font size"]);
        assert!(labels("blur").contains(&"Translucency"));
        assert!(labels("   ").is_empty());
        assert!(labels("nothing like this").is_empty());
    }
}
