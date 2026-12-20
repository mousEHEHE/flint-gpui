//! What the search field above the settings sections finds.

use super::SettingsSection;
use SettingsSection::*;

pub(crate) struct SearchEntry {
    pub section: SettingsSection,
    pub label: &'static str,
    keywords: &'static str,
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
    }
}

// shortcut: hand-kept list of the rows on each page; add a line with each new row.
const ENTRIES: &[SearchEntry] = &[
    entry(Vault, "Lock now", "lock vault"),
    entry(
        Vault,
        "Unlock with Touch ID",
        "windows hello biometric fingerprint",
    ),
    entry(Vault, "Remember unlock", "stay unlocked password timeout"),
    entry(Vault, "Master password", "change password"),
    entry(Vault, "Recovery phrase", "recovery words backup"),
    entry(Vault, "Delete vault", "erase remove reset"),
    entry(Sync, "Sign in with GitHub", "account login cloud"),
    entry(Sync, "Sync now", "status cloud"),
    entry(Sync, "Devices", "computers sign out"),
    entry(Sync, "Delete account", "remove account"),
    entry(Teams, "Create or join a team", "share invite members"),
    entry(Teams, "Team vaults", "shared hosts who sees it"),
    entry(Appearance, "Theme", "dark light system mode"),
    entry(Appearance, "Dark theme", "colors"),
    entry(Appearance, "Light theme", "colors"),
    entry(Appearance, "App icon", "dock icon"),
    entry(Appearance, "Theme files", "themes folder export"),
    entry(
        Appearance,
        "Translucency",
        "blur transparent opacity window",
    ),
    entry(
        Appearance,
        "Adjust panes separately",
        "transparency translucency panes",
    ),
    entry(Appearance, "Interface size", "zoom scale ui"),
    entry(Appearance, "Interface font", "ui font family typeface"),
    entry(Appearance, "Interface font size", "text size"),
    entry(Appearance, "Data font", "monospace mono addresses paths"),
    entry(Appearance, "Show recent hosts", "sidebar recent"),
    entry(Appearance, "Recent hosts", "sidebar recent count limit"),
    entry(
        Appearance,
        "Next to a host's name",
        "sidebar subtitle address user",
    ),
    entry(Appearance, "Compact rows", "sidebar density"),
    entry(Appearance, "Coloured host icons", "sidebar colored distro"),
    entry(Appearance, "Show groups", "sidebar folders"),
    entry(Appearance, "Show pinned", "sidebar starred favorites"),
    entry(Appearance, "Show the feedback button", "sidebar feedback"),
    entry(Appearance, "Server panel", "sections inspector"),
    entry(Appearance, "Reset all appearance settings", "defaults"),
    entry(Terminal, "Font", "terminal font family monospace"),
    entry(Terminal, "Font size", "terminal zoom text size"),
    entry(Terminal, "Color scheme", "terminal colors palette colour"),
    entry(
        Terminal,
        "Suggest commands from history",
        "autocomplete suggestions",
    ),
    entry(Terminal, "Copy on select", "clipboard selection"),
    entry(Terminal, "Use Option as Meta", "alt key meta"),
    entry(Terminal, "Editor command", "vim nano edit remote files"),
    entry(Terminal, "Presets", "vim vi nvim nano editor"),
    entry(
        Terminal,
        "Open files in this editor on double-click and Enter",
        "editor default open",
    ),
    entry(Terminal, "Line height", "terminal row spacing leading"),
    entry(Terminal, "Padding", "terminal margin space edges"),
    entry(
        Terminal,
        "Shape",
        "terminal cursor block bar underline caret",
    ),
    entry(Terminal, "Blink", "terminal cursor blinking caret"),
    entry(Terminal, "Bell", "terminal flash beep sound alert"),
    entry(Terminal, "Scrollback", "terminal history lines buffer"),
    entry(
        Terminal,
        "Keepalive",
        "terminal connection timeout ping idle",
    ),
    entry(Terminal, "Reset all terminal settings", "defaults"),
    entry(
        Shortcuts,
        "Keyboard shortcuts",
        "keys bindings keymap hotkeys",
    ),
    entry(Keys, "SSH keys", "private key identity"),
    entry(Keys, "Add key", "import generate paste private key"),
    entry(Snippets, "Snippets", "commands scripts"),
    entry(Network, "Proxies", "socks http jump"),
    entry(Network, "Add proxy", "socks http"),
    entry(Network, "Default proxy", "routing"),
    entry(Network, "Use the default proxy for", "routing hosts"),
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
    entry(About, "Export settings", "backup save preferences"),
    entry(About, "Import settings", "restore load preferences"),
    entry(About, "Help", "repository report issue diagnostics"),
];

/// Entries whose label, keywords or section name hold every word of `query`.
pub(crate) fn search(query: &str) -> Vec<&'static SearchEntry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    ENTRIES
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
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_in_a_listed_section_and_unique_there() {
        let mut seen = std::collections::HashSet::new();
        for entry in ENTRIES {
            assert!(
                SettingsSection::all().contains(&entry.section),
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
