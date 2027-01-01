//! Which preferences follow the user to their other devices, and what to do with another
//! device's.

use gpui::App;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::i18n::tr;
use crate::key;
use crate::preferences::Preferences;
use crate::vault::SettingsState;

/// The preferences that suit every device, by JSON key, with the banner's name for each.
/// Sizes of this screen and window, see-through, security, the recording of sessions and the
/// sidebar layout (synced on its own) stay on each device.
const SYNCED_SETTINGS: [(&str, &str); 35] = [
    ("theme", key!("theme")),
    ("dark_theme", key!("dark theme")),
    ("light_theme", key!("light theme")),
    ("ui_font_family", key!("interface font")),
    ("ui_font_size", key!("interface font size")),
    ("mono_font_family", key!("data font")),
    ("terminal_font", key!("terminal font")),
    ("terminal_font_family", key!("terminal font")),
    ("terminal_font_size", key!("terminal font size")),
    ("terminal_scheme", key!("terminal colors")),
    ("terminal_highlights", key!("highlighted words")),
    ("terminal_cursor_shape", key!("cursor")),
    ("is_terminal_cursor_blinking", key!("cursor")),
    ("terminal_line_height", key!("line height")),
    ("terminal_scrollback_lines", key!("scrollback")),
    ("terminal_padding", key!("terminal padding")),
    ("terminal_bell", key!("bell")),
    ("is_command_notice_on", key!("command notifications")),
    ("terminal_keepalive_secs", key!("keepalive")),
    ("is_copy_on_select", key!("copy on select")),
    ("is_suggestions_enabled", key!("suggestions")),
    ("host_subtitle", key!("host subtitle")),
    ("is_sidebar_compact", key!("compact rows")),
    ("is_sidebar_icons_colored", key!("colored host icons")),
    ("app_icon", key!("app icon")),
    ("editor_command", key!("editor")),
    ("is_editor_default_open", key!("editor")),
    ("is_files_shown_on_open", key!("files of a new tab")),
    ("tabs_placement", key!("layout")),
    ("host_list_style", key!("layout")),
    ("shortcuts", key!("shortcuts")),
    ("is_local_terminal_shown", key!("what you use")),
    ("is_agents_shown", key!("what you use")),
    ("is_old_servers_shown", key!("what you use")),
    ("is_x11_shown", key!("what you use")),
];

/// A family that is missing here would fall back to the default, so the local one stays.
const FONT_KEYS: [&str; 3] = ["ui_font_family", "mono_font_family", "terminal_font_family"];

/// What to do with the settings in the vault.
#[derive(Debug, PartialEq)]
pub enum Decision {
    Nothing,
    /// Nothing to apply, but remember the version so it is not looked at again.
    MarkApplied,
    ApplySilently,
    Offer {
        device_name: String,
        labels: Vec<&'static str>,
    },
    /// No device uploaded yet: this one's settings go up.
    Seed,
}

pub fn portable_json(prefs: &Preferences) -> String {
    let all = serde_json::to_value(prefs).unwrap_or_default();
    let portable: Map<String, Value> = SYNCED_SETTINGS
        .iter()
        .filter_map(|(key, _)| Some((key.to_string(), all.get(key)?.clone())))
        .collect();
    Value::Object(portable).to_string()
}

/// `current` with the synced settings of `json` on top. A value this build cannot read keeps
/// the local one.
pub fn apply_portable(
    current: &Preferences,
    json: &str,
    is_same_os: bool,
    is_font_installed: impl Fn(&str) -> bool,
) -> Preferences {
    let (Ok(Value::Object(remote)), Ok(Value::Object(mut merged))) = (
        serde_json::from_str::<Value>(json),
        serde_json::to_value(current),
    ) else {
        return current.clone();
    };
    // A new device of someone whose settings are older than these choices: they had the section
    // and the files, and "hidden" from here would later reach their other devices.
    for key in ["is_agents_shown", "is_files_shown_on_open"] {
        if current.applied_settings_version.is_none() && !remote.contains_key(key) {
            merged.insert(key.into(), true.into());
        }
    }
    for (key, _) in SYNCED_SETTINGS {
        let Some(value) = remote.get(key) else {
            continue;
        };
        // Overrides are spelled "cmd-…" on macOS and "ctrl-…" elsewhere.
        if key == "shortcuts" && !is_same_os {
            continue;
        }
        let is_missing_font =
            FONT_KEYS.contains(&key) && value.as_str().is_some_and(|name| !is_font_installed(name));
        if is_missing_font {
            continue;
        }
        let previous = merged.insert(key.to_string(), value.clone());
        // Not every field falls back on its own, so one bad value must not drop the rest.
        if serde_json::from_value::<Preferences>(Value::Object(merged.clone())).is_err() {
            match previous {
                Some(previous) => merged.insert(key.to_string(), previous),
                None => merged.remove(key),
            };
        }
    }
    serde_json::from_value(Value::Object(merged)).unwrap_or_else(|_| current.clone())
}

/// The banner's names of the settings that applying `json` would change, each once.
pub fn changed_labels(
    current: &Preferences,
    json: &str,
    is_same_os: bool,
    is_font_installed: impl Fn(&str) -> bool,
) -> Vec<&'static str> {
    let applied = apply_portable(current, json, is_same_os, is_font_installed);
    let before = serde_json::to_value(current).unwrap_or_default();
    let after = serde_json::to_value(&applied).unwrap_or_default();
    let mut labels = Vec::new();
    for (key, label) in SYNCED_SETTINGS {
        let label = tr(label);
        if before.get(key) != after.get(key) && !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels
}

/// `labels` is a function because listing the installed fonts is slow, and most calls end
/// before they need it.
pub fn decide(
    remote: Option<&SettingsState>,
    own_device: Uuid,
    applied: Option<Uuid>,
    is_auto: bool,
    is_local_default: bool,
    labels: impl FnOnce(&SettingsState) -> Vec<&'static str>,
) -> Decision {
    let Some(remote) = remote else {
        return if is_local_default {
            Decision::Nothing
        } else {
            Decision::Seed
        };
    };
    if applied == Some(remote.version) {
        return Decision::Nothing;
    }
    if remote.device_id == own_device {
        return Decision::MarkApplied;
    }
    let labels = labels(remote);
    if labels.is_empty() {
        return Decision::MarkApplied;
    }
    // Never applied here: a device that was already set up is asked before it changes.
    let is_silent = match applied {
        None => is_local_default,
        Some(_) => is_auto,
    };
    if is_silent {
        return Decision::ApplySilently;
    }
    Decision::Offer {
        device_name: remote.device_name.clone(),
        labels,
    }
}

pub fn is_same_os(remote: &SettingsState) -> bool {
    remote.os == std::env::consts::OS
}

/// What `apply_portable` and `changed_labels` ask about fonts. Slow: lists the system fonts.
pub fn font_check(cx: &App) -> impl Fn(&str) -> bool {
    let installed = cx.text_system().all_font_names();
    move |name| installed.iter().any(|font| font == name)
}

pub fn own_device_id(cx: &mut App) -> Uuid {
    if let Some(id) = cx
        .try_global::<Preferences>()
        .and_then(|prefs| prefs.device_id)
    {
        return id;
    }
    let id = Uuid::new_v4();
    Preferences::update(cx, |prefs| prefs.device_id = Some(id));
    id
}

/// Applied or turned down: either way not offered again.
pub fn mark_applied(version: Uuid, cx: &mut App) {
    if cx
        .try_global::<Preferences>()
        .and_then(|prefs| prefs.applied_settings_version)
        != Some(version)
    {
        Preferences::update(cx, |prefs| prefs.applied_settings_version = Some(version));
    }
}

/// The name the other devices show in "Settings changed on …".
pub fn device_name() -> String {
    let name = crate::account::api::host_name().unwrap_or_default();
    let name = name.trim().trim_end_matches(".local").trim();
    if !name.is_empty() {
        return name.to_string();
    }
    match std::env::consts::OS {
        "macos" => "Mac",
        "windows" => "Windows",
        _ => "another device",
    }
    .to_string()
}

/// This device's settings as the vault keeps them. `updated_at` 0 loses to any edit.
pub fn state_of(prefs: &Preferences, device_id: Uuid, updated_at: i64) -> SettingsState {
    SettingsState {
        json: portable_json(prefs),
        version: Uuid::new_v4(),
        updated_at,
        device_id,
        device_name: device_name(),
        os: std::env::consts::OS.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(device_id: Uuid) -> SettingsState {
        SettingsState {
            json: "{}".into(),
            version: Uuid::new_v4(),
            updated_at: 1,
            device_id,
            device_name: "laptop".into(),
            os: "macos".into(),
        }
    }

    fn theme(_: &SettingsState) -> Vec<&'static str> {
        vec!["theme"]
    }

    fn unchanged(_: &SettingsState) -> Vec<&'static str> {
        Vec::new()
    }

    #[test]
    fn decisions() {
        let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
        let theirs = remote(other);
        let offer = Decision::Offer {
            device_name: "laptop".into(),
            labels: vec!["theme"],
        };
        // First device with default settings takes the account's settings as they are.
        assert_eq!(
            decide(Some(&theirs), me, None, false, true, theme),
            Decision::ApplySilently
        );
        // A device already set up is asked first.
        assert_eq!(decide(Some(&theirs), me, None, false, false, theme), offer);
        // Its own edit never asks.
        assert_eq!(
            decide(Some(&remote(me)), me, None, false, false, theme),
            Decision::MarkApplied
        );
        // Applied or skipped already: not offered again.
        assert_eq!(
            decide(Some(&theirs), me, Some(theirs.version), false, false, theme),
            Decision::Nothing
        );
        // A newer version after a skip is offered.
        let skipped = Some(Uuid::new_v4());
        assert_eq!(
            decide(Some(&theirs), me, skipped, false, true, theme),
            offer
        );
        assert_eq!(
            decide(Some(&theirs), me, skipped, true, false, theme),
            Decision::ApplySilently
        );
        assert_eq!(
            decide(Some(&theirs), me, skipped, false, false, unchanged),
            Decision::MarkApplied
        );
        assert_eq!(decide(None, me, None, false, false, theme), Decision::Seed);
        assert_eq!(
            decide(None, me, None, false, true, theme),
            Decision::Nothing
        );
    }

    fn installed(name: &str) -> bool {
        name == "Fira Code"
    }

    #[test]
    fn a_font_missing_here_keeps_the_local_one() {
        let current = Preferences {
            terminal_font_family: Some("Fira Code".into()),
            applied_settings_version: Some(Uuid::new_v4()),
            ..Preferences::default()
        };
        let json =
            r#"{"terminal_font_family":"Comic Mono","ui_font_family":"Fira Code","theme":"light"}"#;
        let applied = apply_portable(&current, json, true, installed);
        assert_eq!(applied.terminal_font_family.as_deref(), Some("Fira Code"));
        assert_eq!(applied.ui_font_family.as_deref(), Some("Fira Code"));
        assert_eq!(
            changed_labels(&current, json, true, installed),
            vec!["theme", "interface font"]
        );
        // Back to the default font is always there.
        let applied = apply_portable(
            &current,
            r#"{"terminal_font_family":null}"#,
            true,
            installed,
        );
        assert_eq!(applied.terminal_font_family, None);
    }

    #[test]
    fn shortcuts_apply_only_on_the_same_os() {
        let json = r#"{"shortcuts":{"new_tab":"cmd-y"}}"#;
        let current = Preferences {
            applied_settings_version: Some(Uuid::new_v4()),
            ..Preferences::default()
        };
        let applied = apply_portable(&current, json, true, installed);
        assert_eq!(applied.shortcuts["new_tab"].as_deref(), Some("cmd-y"));
        assert!(apply_portable(&current, json, false, installed)
            .shortcuts
            .is_empty());
        assert!(changed_labels(&current, json, false, installed).is_empty());
    }

    #[test]
    fn keys_outside_the_list_and_bad_values_change_nothing() {
        let current = Preferences::default();
        let json = r#"{
            "ui_scale": 2.0,
            "translucency": 0,
            "remember_unlock": "day",
            "lock_after": "five_minutes",
            "is_locked_on_sleep": true,
            "is_settings_auto_applied": true,
            "no_such_key": 1,
            "terminal_font_size": "huge",
            "is_copy_on_select": "yes",
            "terminal_scheme": "no-such-scheme",
            "terminal_highlights": [
                {"pattern": "ok", "color": "no-such-color"},
                {"pattern": "error", "color": "red"}
            ],
            "is_sidebar_compact": true
        }"#;
        let applied = apply_portable(&current, json, true, installed);
        assert_eq!(applied.ui_scale, None);
        assert_eq!(applied.translucency, current.translucency);
        assert!(!applied.is_settings_auto_applied);
        assert_eq!(applied.terminal_font_size, current.terminal_font_size);
        assert!(!applied.is_copy_on_select);
        assert!(applied.is_sidebar_compact);
        assert_eq!(applied.terminal_highlights.len(), 1);
        for garbage in ["", "not json", "[1]", "null", r#"{"theme":"#] {
            apply_portable(&current, garbage, true, installed);
        }
    }

    #[test]
    fn settings_from_before_the_choice_do_not_hide_the_agents() {
        let old = r#"{"theme":"light"}"#;
        let is_shown_after = |is_agents_shown, applied_settings_version, json| {
            let current = Preferences {
                is_agents_shown,
                applied_settings_version,
                ..Preferences::default()
            };
            apply_portable(&current, json, true, installed).is_agents_shown
        };
        let applied = Some(Uuid::new_v4());
        assert!(is_shown_after(true, applied, old));
        assert!(is_shown_after(true, None, old));
        // A new device takes them over as they were; later its own choice stays.
        assert!(is_shown_after(false, None, old));
        assert!(!is_shown_after(false, applied, old));

        let hidden = r#"{"is_agents_shown":false}"#;
        assert!(!is_shown_after(true, applied, hidden));
        assert!(!is_shown_after(false, None, hidden));
    }

    #[test]
    fn another_device_cannot_turn_recording_on() {
        let json = r#"{"is_session_recording":true,"session_log_folder":"/theirs"}"#;
        let applied = apply_portable(&Preferences::default(), json, true, |_| true);
        assert!(!applied.is_session_recording);
        assert_eq!(applied.session_log_folder, None);
    }

    #[test]
    fn portable_json_has_only_the_synced_settings() {
        let prefs = Preferences {
            device_id: Some(Uuid::new_v4()),
            applied_settings_version: Some(Uuid::new_v4()),
            is_settings_auto_applied: true,
            ..Preferences::default()
        };
        let json: Map<String, Value> = serde_json::from_str(&portable_json(&prefs)).unwrap();
        let keys: Vec<&str> = json.keys().map(String::as_str).collect();
        let mut synced: Vec<&str> = SYNCED_SETTINGS.iter().map(|(key, _)| *key).collect();
        synced.sort();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(sorted, synced);
        // Round trip: applying our own json changes nothing.
        assert!(changed_labels(&prefs, &portable_json(&prefs), true, |_| true).is_empty());
    }
}
