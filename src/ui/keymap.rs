//! The shortcuts a user can rebind: one table of commands with their default
//! chords, the overrides saved in preferences, and the bindings made from both.
//!
//! Every label and hint badge reads the chord from here, so a rebind shows up
//! everywhere at once.

use std::collections::BTreeMap;

use gpui::{
    Action, App, KeyBinding, KeyBindingMetaIndex, KeybindingKeystroke, Keystroke, Modifiers,
    SharedString,
};

use crate::key;
use crate::preferences::Preferences;
use crate::ui::app_view::{
    ActivateTab1, ActivateTab2, ActivateTab3, ActivateTab4, ActivateTab5, ActivateTab6,
    ActivateTab7, ActivateTab8, ActivateTab9, CloseTab, CloseTerminalTab, DecreaseUiScale,
    FocusNextPane, FocusPreviousPane, GoToTerminalFolder, IncreaseUiScale, JoinTerminals,
    LockVault, NewConnection, NewTerminal, NextTab, NextTerminalTab, OpenLocalTerminal, PrevTab,
    PrevTerminalTab, Quit, ReopenClosedTab, ResetUiScale, ShowFiles, SplitLocalTerminal,
    SplitTerminal, ToggleCommandPalette, ToggleFilesFocus, ToggleServerPanel, ToggleSettings,
    ToggleSftpPane, ToggleSidebar,
};
use crate::ui::file_editor::{SaveFile, KEY_CONTEXT as FILE_EDITOR};
use crate::ui::file_pane_keys::{PaneCommand, KEY_CONTEXT as FILE_PANE};
use crate::ui::keyboard_layout::{chord_variants, unshifted_us_key, us_layout_key};
use crate::ui::server_form::{SaveForm, KEY_CONTEXT as SERVER_FORM};
use crate::ui::servers_view::{DeleteSelectedHosts, FocusHostSearch, KEY_CONTEXT as HOST_LIST};
use crate::ui::terminal_grid::{
    FocusTileDown, FocusTileLeft, FocusTileRight, FocusTileUp, ToggleGrid,
    KEY_CONTEXT as TERMINAL_GRID,
};
use crate::ui::terminal_search::ToggleSearch;
use crate::ui::terminal_view::{
    ClearScreen, CopySelection, DecreaseFontSize, FillPassword, IncreaseFontSize, NextCommand,
    Paste, PreviousCommand, ResetFontSize, SelectAll,
};

/// Command id to chord. `None` means the user removed the shortcut; a command
/// that is missing keeps its default.
pub type Overrides = BTreeMap<String, Option<String>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    General,
    Tabs,
    Terminal,
    Files,
    Hosts,
}

impl Group {
    pub const ALL: [Group; 5] = [
        Group::General,
        Group::Tabs,
        Group::Terminal,
        Group::Files,
        Group::Hosts,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::General => key!("General"),
            Group::Tabs => key!("Tabs & panes"),
            Group::Terminal => key!("Terminal"),
            Group::Files => key!("Files"),
            Group::Hosts => key!("Host list"),
        }
    }
}

/// How a command runs: a gpui action bound in the keymap, or a file pane
/// command the pane reads from its own key handler.
#[derive(Clone, Copy)]
enum Run {
    Action(fn(&str, Option<&str>) -> KeyBinding),
    Pane(PaneCommand),
}

pub struct Command {
    pub id: &'static str,
    pub label: &'static str,
    pub group: Group,
    mac: &'static str,
    other: &'static str,
    context: Option<&'static str>,
    run: Run,
}

impl Command {
    /// The first default chord, the one labels show.
    fn default_chord(&self, defaults: Defaults) -> Option<&'static str> {
        self.default_chords(defaults).next()
    }

    /// A default may list more chords after a space; all run the command
    /// until the user sets their own.
    fn default_chords(&self, defaults: Defaults) -> impl Iterator<Item = &'static str> {
        let (_, mac, other) = TERMIUS_CHORDS
            .iter()
            .find(|(id, ..)| defaults.is_termius && *id == self.id)
            .copied()
            .unwrap_or((self.id, self.mac, self.other));
        let chords = if defaults.is_mac { mac } else { other };
        chords.split_whitespace()
    }
}

fn action<A: Action + Default>(chord: &str, context: Option<&str>) -> KeyBinding {
    KeyBinding::new(chord, A::default(), context)
}

const TERMINAL: Option<&str> = Some("Terminal");

const fn global(
    id: &'static str,
    label: &'static str,
    group: Group,
    mac: &'static str,
    other: &'static str,
    bind: fn(&str, Option<&str>) -> KeyBinding,
) -> Command {
    Command {
        id,
        label,
        group,
        mac,
        other,
        context: None,
        run: Run::Action(bind),
    }
}

const fn terminal(
    id: &'static str,
    label: &'static str,
    mac: &'static str,
    other: &'static str,
    bind: fn(&str, Option<&str>) -> KeyBinding,
) -> Command {
    Command {
        id,
        label,
        group: Group::Terminal,
        mac,
        other,
        context: TERMINAL,
        run: Run::Action(bind),
    }
}

const fn in_grid(
    id: &'static str,
    label: &'static str,
    mac: &'static str,
    other: &'static str,
    bind: fn(&str, Option<&str>) -> KeyBinding,
) -> Command {
    Command {
        id,
        label,
        group: Group::Tabs,
        mac,
        other,
        context: Some(TERMINAL_GRID),
        run: Run::Action(bind),
    }
}

const fn files(
    id: &'static str,
    label: &'static str,
    mac: &'static str,
    other: &'static str,
    command: PaneCommand,
) -> Command {
    Command {
        id,
        label,
        group: Group::Files,
        mac,
        other,
        context: Some(FILE_PANE),
        run: Run::Pane(command),
    }
}

const fn hosts(
    id: &'static str,
    label: &'static str,
    mac: &'static str,
    other: &'static str,
    bind: fn(&str, Option<&str>) -> KeyBinding,
) -> Command {
    Command {
        id,
        label,
        group: Group::Hosts,
        mac,
        other,
        context: Some(HOST_LIST),
        run: Run::Action(bind),
    }
}

use Group::{General, Tabs};

// Off macOS, plain Ctrl+letter belongs to readline at a shell prompt, so the
// app chords take Ctrl+Shift, as in Windows Terminal. Tab cycling uses
// Ctrl+Tab there: bracket keys are shifted on most layouts. Shift+symbol is
// spelled as the symbol it types ("cmd-}"), the way gpui reports the press.
#[rustfmt::skip]
pub const COMMANDS: &[Command] = &[
    global("app.quit", key!("Quit"), General, "cmd-q", "", action::<Quit>),
    global("app.settings", key!("Settings"), General, "cmd-,", "ctrl-,", action::<ToggleSettings>),
    global("app.command_palette", key!("Command palette"), General, "cmd-p", "ctrl-shift-p", action::<ToggleCommandPalette>),
    global("app.lock", key!("Lock vault"), General, "cmd-l", "ctrl-shift-l", action::<LockVault>),
    global("app.new_host", key!("New host"), General, "cmd-t", "ctrl-shift-t", action::<NewConnection>),
    global("app.toggle_sidebar", key!("Show or hide sidebar"), General, "ctrl-cmd-s", "ctrl-shift-s", action::<ToggleSidebar>),
    Command {
        id: "app.save_host",
        label: key!("Save host form"),
        group: General,
        mac: "cmd-s cmd-enter",
        other: "ctrl-s ctrl-enter",
        context: Some(SERVER_FORM),
        run: Run::Action(action::<SaveForm>),
    },
    global("app.zoom_in", key!("Zoom in"), General, "cmd-alt-=", "ctrl-alt-=", action::<IncreaseUiScale>),
    global("app.zoom_out", key!("Zoom out"), General, "cmd-alt--", "ctrl-alt--", action::<DecreaseUiScale>),
    global("app.zoom_reset", key!("Reset zoom"), General, "cmd-alt-0", "ctrl-alt-0", action::<ResetUiScale>),
    global("tabs.new_terminal", key!("New terminal"), Tabs, "cmd-n", "ctrl-shift-n", action::<NewTerminal>),
    global("tabs.local_terminal", key!("Local terminal"), Tabs, "cmd-alt-t", "ctrl-alt-shift-t", action::<OpenLocalTerminal>),
    global("tabs.split", key!("Split terminal"), Tabs, "cmd-d", "ctrl-shift-d", action::<SplitTerminal>),
    global("tabs.join", key!("Join terminals"), Tabs, "cmd-j", "ctrl-shift-j", action::<JoinTerminals>),
    global("tabs.local_beside", key!("Local terminal beside"), Tabs, "cmd-shift-d", "ctrl-alt-shift-d", action::<SplitLocalTerminal>),
    global("tabs.toggle_files", key!("Show or hide files"), Tabs, "cmd-b", "ctrl-shift-b", action::<ToggleSftpPane>),
    global("tabs.server_panel", key!("Show or hide server panel"), Tabs, "cmd-i", "ctrl-shift-i", action::<ToggleServerPanel>),
    global("tabs.focus_files", key!("Focus files"), Tabs, "cmd-shift-e", "ctrl-shift-e", action::<ToggleFilesFocus>),
    global("tabs.terminal_folder", key!("Go to the terminal's folder"), Tabs, "", "", action::<GoToTerminalFolder>),
    global("tabs.close", key!("Close tab"), Tabs, "cmd-w", "ctrl-shift-w", action::<CloseTab>),
    // Off macOS Ctrl+Shift+T is already New host, the twin of Cmd+T.
    global("tabs.reopen", key!("Reopen closed tab"), Tabs, "cmd-shift-t", "ctrl-shift-r", action::<ReopenClosedTab>),
    global("tabs.next", key!("Next tab"), Tabs, "cmd-}", "ctrl-tab", action::<NextTab>),
    global("tabs.prev", key!("Previous tab"), Tabs, "cmd-{", "ctrl-shift-tab", action::<PrevTab>),
    global("tabs.tab_1", key!("Go to tab 1"), Tabs, "cmd-1", "ctrl-1", action::<ActivateTab1>),
    global("tabs.tab_2", key!("Go to tab 2"), Tabs, "cmd-2", "ctrl-2", action::<ActivateTab2>),
    global("tabs.tab_3", key!("Go to tab 3"), Tabs, "cmd-3", "ctrl-3", action::<ActivateTab3>),
    global("tabs.tab_4", key!("Go to tab 4"), Tabs, "cmd-4", "ctrl-4", action::<ActivateTab4>),
    global("tabs.tab_5", key!("Go to tab 5"), Tabs, "cmd-5", "ctrl-5", action::<ActivateTab5>),
    global("tabs.tab_6", key!("Go to tab 6"), Tabs, "cmd-6", "ctrl-6", action::<ActivateTab6>),
    global("tabs.tab_7", key!("Go to tab 7"), Tabs, "cmd-7", "ctrl-7", action::<ActivateTab7>),
    global("tabs.tab_8", key!("Go to tab 8"), Tabs, "cmd-8", "ctrl-8", action::<ActivateTab8>),
    global("tabs.tab_9", key!("Go to tab 9"), Tabs, "cmd-9", "ctrl-9", action::<ActivateTab9>),
    // Off macOS Ctrl+Tab is taken by the session tabs, and vim has Ctrl+PageDown.
    global("tabs.next_terminal", key!("Next terminal tab"), Tabs, "ctrl-tab", "ctrl-shift-pagedown", action::<NextTerminalTab>),
    global("tabs.prev_terminal", key!("Previous terminal tab"), Tabs, "ctrl-shift-tab", "ctrl-shift-pageup", action::<PrevTerminalTab>),
    global("tabs.close_terminal", key!("Close terminal tab"), Tabs, "cmd-shift-w", "ctrl-alt-shift-w", action::<CloseTerminalTab>),
    global("tabs.other_pane", key!("Focus next pane"), Tabs, "cmd-alt-right", "ctrl-shift-o", action::<FocusNextPane>),
    global("tabs.previous_pane", key!("Focus previous pane"), Tabs, "cmd-alt-left", "ctrl-alt-shift-o", action::<FocusPreviousPane>),
    global("tabs.sftp", "SFTP", Tabs, "cmd-shift-s", "ctrl-alt-shift-s", action::<ShowFiles>),
    global("tabs.grid", key!("Show or leave the terminal grid"), Tabs, "cmd-g", "ctrl-shift-g", action::<ToggleGrid>),
    in_grid("tabs.tile_left", key!("Grid: tile on the left"), "ctrl-cmd-left", "ctrl-shift-left", action::<FocusTileLeft>),
    in_grid("tabs.tile_right", key!("Grid: tile on the right"), "ctrl-cmd-right", "ctrl-shift-right", action::<FocusTileRight>),
    in_grid("tabs.tile_up", key!("Grid: tile above"), "ctrl-cmd-up", "ctrl-shift-up", action::<FocusTileUp>),
    in_grid("tabs.tile_down", key!("Grid: tile below"), "ctrl-cmd-down", "ctrl-shift-down", action::<FocusTileDown>),
    terminal("terminal.copy", key!("Copy"), "cmd-c", "ctrl-shift-c", action::<CopySelection>),
    terminal("terminal.paste", key!("Paste"), "cmd-v", "ctrl-shift-v", action::<Paste>),
    terminal("terminal.select_all", key!("Select all"), "cmd-a", "ctrl-shift-a", action::<SelectAll>),
    terminal("terminal.clear", key!("Clear screen"), "cmd-k", "ctrl-shift-k", action::<ClearScreen>),
    terminal("terminal.find", key!("Find"), "cmd-f", "ctrl-shift-f", action::<ToggleSearch>),
    // Off macOS as in VS Code: Ctrl+Shift+arrows move in the grid, and desktops take Ctrl+Alt+arrows.
    terminal("terminal.previous_command", key!("Previous command"), "cmd-up", "ctrl-up", action::<PreviousCommand>),
    terminal("terminal.next_command", key!("Next command"), "cmd-down", "ctrl-down", action::<NextCommand>),
    terminal("terminal.fill_password", key!("Fill saved password"), "cmd-shift-p", "ctrl-alt-shift-p", action::<FillPassword>),
    terminal("terminal.font_bigger", key!("Bigger text"), "cmd-=", "ctrl-=", action::<IncreaseFontSize>),
    terminal("terminal.font_smaller", key!("Smaller text"), "cmd--", "ctrl--", action::<DecreaseFontSize>),
    terminal("terminal.font_reset", key!("Default text size"), "cmd-0", "ctrl-0", action::<ResetFontSize>),
    files("files.edit", key!("Edit in flint"), "cmd-e", "ctrl-e", PaneCommand::Edit),
    Command {
        id: "files.save_edit",
        label: key!("Save the file in the editor"),
        group: Group::Files,
        mac: "cmd-s",
        other: "ctrl-s",
        context: Some(FILE_EDITOR),
        run: Run::Action(action::<SaveFile>),
    },
    files("files.rename", key!("Rename"), "f2", "f2", PaneCommand::Rename),
    // F5 needs Fn on laptops and most laptops have no Delete key, so these
    // keep a second chord.
    files("files.delete", key!("Delete"), "cmd-backspace delete", "delete ctrl-backspace", PaneCommand::Delete),
    files("files.transfer", key!("Upload or download"), "cmd-enter f5", "f5 ctrl-enter", PaneCommand::Transfer),
    files("files.refresh", key!("Refresh"), "cmd-r", "ctrl-r", PaneCommand::Refresh),
    files("files.filter", key!("Filter"), "cmd-f", "ctrl-f", PaneCommand::ToggleFilter),
    files("files.select_all", key!("Select all"), "cmd-a", "ctrl-a", PaneCommand::SelectAll),
    files("files.new_folder", key!("New folder"), "cmd-shift-n", "f7", PaneCommand::NewFolder),
    files("files.hidden", key!("Show or hide hidden files"), "cmd->", "ctrl->", PaneCommand::ToggleHidden),
    files("files.back", key!("Back"), "cmd-[", "alt-left", PaneCommand::Back),
    files("files.forward", key!("Forward"), "cmd-]", "alt-right", PaneCommand::Forward),
    files("files.copy", key!("Copy files"), "cmd-c", "ctrl-c", PaneCommand::Copy),
    files("files.paste", key!("Paste files"), "cmd-v", "ctrl-v", PaneCommand::Paste),
    hosts("hosts.delete", key!("Delete hosts"), "cmd-backspace", "delete", action::<DeleteSelectedHosts>),
    hosts("hosts.search", key!("Search hosts"), "cmd-f", "ctrl-f", action::<FocusHostSearch>),
];

/// Marks the bindings made from this table, so `apply` can take them out
/// again. 0 keeps gpui's precedence rules the same as for unmarked bindings.
const REBINDABLE: KeyBindingMetaIndex = KeyBindingMetaIndex(0);

const IS_MAC: bool = cfg!(target_os = "macos");

/// The chords of the Termius-like layout, where Termius has another key for
/// the same thing. New host and Clear screen make room for them.
#[rustfmt::skip]
const TERMIUS_CHORDS: &[(&str, &str, &str)] = &[
    ("app.command_palette", "cmd-k cmd-t cmd-p", "ctrl-shift-k ctrl-shift-t ctrl-shift-p"),
    ("app.new_host", "cmd-alt-n", "ctrl-alt-shift-n"),
    ("tabs.server_panel", "cmd-. cmd-i", "ctrl-shift-i"),
    ("terminal.clear", "cmd-shift-k", "ctrl-alt-shift-k"),
];

/// Which default chords are in force.
#[derive(Clone, Copy, PartialEq)]
struct Defaults {
    is_mac: bool,
    is_termius: bool,
}

fn defaults(cx: &App) -> Defaults {
    Defaults {
        is_mac: IS_MAC,
        is_termius: cx
            .try_global::<Preferences>()
            .is_some_and(Preferences::is_termius_layout),
    }
}

/// Bind the commands, and again when the layout brings other default chords.
pub fn init(cx: &mut App) {
    apply(cx);
    let mut bound = defaults(cx);
    cx.observe_global::<Preferences>(move |cx| {
        let wanted = defaults(cx);
        if std::mem::replace(&mut bound, wanted) != wanted {
            apply(cx);
        }
    })
    .detach();
}

static NO_OVERRIDES: Overrides = BTreeMap::new();

pub fn command(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.id == id)
}

fn overrides(cx: &App) -> &Overrides {
    cx.try_global::<Preferences>()
        .map_or(&NO_OVERRIDES, |prefs| &prefs.shortcuts)
}

/// A chord gpui can bind: one keystroke that parses.
pub fn is_valid_chord(chord: &str) -> bool {
    !chord.is_empty() && !chord.contains(char::is_whitespace) && Keystroke::parse(chord).is_ok()
}

fn effective_chord<'a>(
    command: &'a Command,
    overrides: &'a Overrides,
    defaults: Defaults,
) -> Option<&'a str> {
    effective_chords(command, overrides, defaults)
        .into_iter()
        .next()
}

/// Every chord that runs the command: the user's one, or all the defaults.
fn effective_chords<'a>(
    command: &'a Command,
    overrides: &'a Overrides,
    defaults: Defaults,
) -> Vec<&'a str> {
    let chords: Vec<&str> = match overrides.get(command.id) {
        Some(custom) => custom.as_deref().into_iter().collect(),
        None => command.default_chords(defaults).collect(),
    };
    chords
        .into_iter()
        .filter(|chord| is_valid_chord(chord))
        .collect()
}

pub fn effective_keystroke(id: &str, cx: &App) -> Option<Keystroke> {
    let chord = effective_chord(command(id)?, overrides(cx), defaults(cx))?;
    Keystroke::parse(chord).ok()
}

/// Bind every command to its chord. Our old bindings are taken out first and
/// all others, gpui-component's included, are put back in the same order.
pub fn apply(cx: &mut App) {
    let kept: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| binding.meta() != Some(REBINDABLE))
        .cloned()
        .collect();
    let ours = bindings(overrides(cx), defaults(cx));
    cx.clear_key_bindings();
    cx.bind_keys(kept);
    cx.bind_keys(ours);
    crate::ui::app_menu::set(cx);
}

fn bindings(overrides: &Overrides, defaults: Defaults) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    for command in COMMANDS {
        let Run::Action(bind) = command.run else {
            continue;
        };
        // Also the spellings of the same keys on the Russian layout.
        for chord in effective_chords(command, overrides, defaults) {
            for variant in chord_variants(chord) {
                bindings.push(bind(&variant, command.context).with_meta(REBINDABLE));
            }
        }
    }
    bindings
}

/// Change one command's chord and bind it at once. A chord equal to the
/// default is stored as no override.
pub fn set_chord(id: &str, chord: Option<String>, cx: &mut App) {
    let Some(command) = command(id) else {
        return;
    };
    let defaults = defaults(cx);
    Preferences::update(cx, |prefs| {
        set_override(&mut prefs.shortcuts, command, chord, defaults)
    });
    apply(cx);
}

/// `set_chord`, after taking the chord away from `others`.
pub fn replace_chord(id: &str, others: &[&Command], chord: String, cx: &mut App) {
    let Some(command) = command(id) else {
        return;
    };
    let defaults = defaults(cx);
    Preferences::update(cx, |prefs| {
        for other in others {
            take_chord(&mut prefs.shortcuts, other, &chord, defaults);
        }
        set_override(&mut prefs.shortcuts, command, Some(chord), defaults);
    });
    apply(cx);
}

pub fn reset(id: Option<&str>, cx: &mut App) {
    Preferences::update(cx, |prefs| match id {
        Some(id) => {
            prefs.shortcuts.remove(id);
        }
        None => prefs.shortcuts.clear(),
    });
    apply(cx);
}

pub fn is_customized(id: &str, cx: &App) -> bool {
    overrides(cx).contains_key(id)
}

pub fn has_customized(cx: &App) -> bool {
    !overrides(cx).is_empty()
}

/// Take `chord` away from `command`, keeping its other default chord if it has one.
fn take_chord(overrides: &mut Overrides, command: &Command, chord: &str, defaults: Defaults) {
    let Ok(taken) = Keystroke::parse(chord) else {
        return;
    };
    let kept = effective_chords(command, overrides, defaults)
        .into_iter()
        .find(|theirs| Keystroke::parse(theirs).is_ok_and(|k| !same_keys(&k, &taken)))
        .map(String::from);
    overrides.insert(command.id.to_string(), kept);
}

fn set_override(
    overrides: &mut Overrides,
    command: &Command,
    chord: Option<String>,
    defaults: Defaults,
) {
    if chord.as_deref() == command.default_chord(defaults) {
        overrides.remove(command.id);
    } else {
        overrides.insert(command.id.to_string(), chord);
    }
}

/// The chord as the platform writes it: "⇧⌘D" on macOS, "Ctrl+Shift+D" elsewhere.
pub fn label(id: &str, cx: &App) -> Option<SharedString> {
    effective_keystroke(id, cx).map(|keystroke| format_chord(&keystroke, IS_MAC).into())
}

/// "Close tab (⌘W)", or just the text when the command has no shortcut.
pub fn with_label(text: &str, id: &str, cx: &App) -> String {
    match label(id, cx) {
        Some(label) => format!("{text} ({label})"),
        None => text.to_string(),
    }
}

/// The badge shown while the hint modifier is held. That modifier is implied
/// and left out; a chord without it, or with Alt, gets no badge.
pub fn hint(id: &str, cx: &App) -> Option<SharedString> {
    hint_label(&effective_keystroke(id, cx)?, IS_MAC).map(SharedString::from)
}

pub fn format_chord(keystroke: &Keystroke, is_mac: bool) -> String {
    let keystroke = &as_pressed(keystroke);
    let modifiers = &keystroke.modifiers;
    let key = key_label(&keystroke.key, is_mac);
    if is_mac {
        let mut label: String = [
            (modifiers.control, '\u{2303}'),
            (modifiers.alt, '\u{2325}'),
            (modifiers.shift, '\u{21E7}'),
            (modifiers.platform, '\u{2318}'),
        ]
        .into_iter()
        .filter_map(|(is_held, symbol)| is_held.then_some(symbol))
        .collect();
        label.push_str(&key);
        return label;
    }
    let mut parts: Vec<&str> = [
        (modifiers.control, "Ctrl"),
        (modifiers.alt, "Alt"),
        (modifiers.shift, "Shift"),
        (modifiers.platform, "Win"),
    ]
    .into_iter()
    .filter_map(|(is_held, name)| is_held.then_some(name))
    .collect();
    parts.push(&key);
    parts.join("+")
}

fn hint_label(keystroke: &Keystroke, is_mac: bool) -> Option<String> {
    let keystroke = &as_pressed(keystroke);
    let modifiers = &keystroke.modifiers;
    let (is_held, other) = if is_mac {
        (modifiers.platform, false)
    } else {
        (modifiers.control, modifiers.platform)
    };
    if !is_held || other || modifiers.alt {
        return None;
    }
    let mut label = String::new();
    if is_mac && modifiers.control {
        label.push('\u{2303}');
    }
    if modifiers.shift {
        label.push('\u{21E7}');
    }
    // The badges use the macOS key symbols everywhere.
    label.push_str(&key_label(&keystroke.key, true));
    Some(label)
}

/// "cmd-}" as the keys pressed: Shift and "]".
// shortcut: assumes a US layout, so "cmd-/" typed with Shift+7 on a German one
// still reads ⇧⌘/; good enough until labels come from the platform's keymap.
fn as_pressed(keystroke: &Keystroke) -> Keystroke {
    let mut pressed = keystroke.clone();
    let mut chars = keystroke.key.chars();
    if let (Some(symbol), None) = (chars.next(), chars.next()) {
        if let Some(key) = unshifted_us_key(symbol) {
            pressed.key = key.to_string();
            pressed.modifiers.shift = true;
        }
    }
    pressed
}

fn key_label(key: &str, is_mac: bool) -> String {
    let named = match key {
        "enter" => Some(if is_mac { "\u{21B5}" } else { "Enter" }),
        "backspace" => Some(if is_mac { "\u{232B}" } else { "Backspace" }),
        "delete" => Some(if is_mac { "\u{2326}" } else { "Del" }),
        "tab" => Some(if is_mac { "\u{21E5}" } else { "Tab" }),
        "escape" => Some(if is_mac { "\u{238B}" } else { "Esc" }),
        "space" => Some("Space"),
        "up" => Some("\u{2191}"),
        "down" => Some("\u{2193}"),
        "left" => Some("\u{2190}"),
        "right" => Some("\u{2192}"),
        "pageup" => Some("PgUp"),
        "pagedown" => Some("PgDn"),
        _ => None,
    };
    if let Some(named) = named {
        return named.to_string();
    }
    let mut chars = key.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The file pane command bound to this key press, if any.
pub fn pane_command(keystroke: &Keystroke, cx: &App) -> Option<PaneCommand> {
    pane_command_in(keystroke, overrides(cx), defaults(cx))
}

fn pane_command_in(
    keystroke: &Keystroke,
    overrides: &Overrides,
    defaults: Defaults,
) -> Option<PaneCommand> {
    let mut typed = keystroke.clone();
    typed.key = typed.key.to_ascii_lowercase();
    COMMANDS.iter().find_map(|command| {
        let Run::Pane(pane_command) = command.run else {
            return None;
        };
        effective_chords(command, overrides, defaults)
            .into_iter()
            .flat_map(chord_variants)
            .filter_map(|variant| Keystroke::parse(&variant).ok())
            .any(|target| typed.should_match(&KeybindingKeystroke::from_keystroke(target)))
            .then_some(pane_command)
    })
}

/// Why a recorded chord cannot simply be set.
pub enum Clash {
    /// A key that cannot be rebound wins where the command runs.
    BuiltIn,
    /// These commands also run on the chord where the command runs.
    Commands(Vec<&'static Command>),
}

pub fn conflict(id: &str, chord: &str, cx: &App) -> Option<Clash> {
    let command = command(id)?;
    let wanted = Keystroke::parse(chord).ok()?;
    let keymap = cx.key_bindings();
    if is_built_in(command, &wanted, keymap.borrow().bindings()) {
        return Some(Clash::BuiltIn);
    }
    let others = conflicts_in(command, chord, overrides(cx), defaults(cx));
    (!others.is_empty()).then_some(Clash::Commands(others))
}

/// Whether a fixed binding in the terminal, the file pane or no context has
/// the chord. Bindings of other contexts (text fields, lists) are left out.
fn is_built_in<'a>(
    command: &Command,
    wanted: &Keystroke,
    bindings: impl IntoIterator<Item = &'a KeyBinding>,
) -> bool {
    bindings.into_iter().any(|binding| {
        let context = binding.predicate().map(|predicate| predicate.to_string());
        let context = context.as_deref();
        let is_app_context = context.is_none_or(|c| c == "Terminal" || c == FILE_PANE);
        binding.meta() != Some(REBINDABLE)
            && is_app_context
            && contexts_overlap(command.context, context)
            && binding.match_keystrokes(std::slice::from_ref(wanted)) == Some(false)
    })
}

fn conflicts_in(
    command: &Command,
    chord: &str,
    overrides: &Overrides,
    defaults: Defaults,
) -> Vec<&'static Command> {
    let Ok(wanted) = Keystroke::parse(chord) else {
        return Vec::new();
    };
    COMMANDS
        .iter()
        .filter(|other| {
            other.id != command.id
                && contexts_overlap(command.context, other.context)
                && effective_chords(other, overrides, defaults)
                    .into_iter()
                    .filter_map(|chord| Keystroke::parse(chord).ok())
                    .any(|theirs| same_keys(&theirs, &wanted))
        })
        .collect()
}

fn contexts_overlap(a: Option<&str>, b: Option<&str>) -> bool {
    a.is_none() || b.is_none() || a == b
}

fn same_keys(a: &Keystroke, b: &Keystroke) -> bool {
    a.key == b.key && a.modifiers == b.modifiers
}

/// Whether the chord takes a key the shell would otherwise get.
pub fn steals_from_terminal(id: &str, cx: &App) -> bool {
    let Some(command) = command(id) else {
        return false;
    };
    effective_chord(command, overrides(cx), defaults(cx))
        .and_then(|chord| Keystroke::parse(chord).ok())
        .is_some_and(|keystroke| takes_terminal_key(command, &keystroke))
}

fn takes_terminal_key(command: &Command, keystroke: &Keystroke) -> bool {
    if command.context == Some(FILE_PANE) {
        return false;
    }
    let modifiers = &keystroke.modifiers;
    let is_plain = !modifiers.control && !modifiers.alt && !modifiers.platform;
    if is_plain {
        return true;
    }
    let is_single_char = keystroke.key.chars().count() == 1;
    // The shell reads Ctrl+letter (readline) and Alt+key (Meta) on every platform.
    let is_ctrl_letter = modifiers.control
        && !modifiers.shift
        && !modifiers.alt
        && !modifiers.platform
        && is_single_char
        && keystroke.key.chars().all(|c| c.is_ascii_alphabetic());
    let is_alt_key = modifiers.alt && !modifiers.control && !modifiers.platform && is_single_char;
    is_ctrl_letter || is_alt_key
}

/// The chord a key press records in Settings, or `None` when the press cannot
/// be a shortcut: a modifier alone, or a key that is not F1-F24 with no
/// modifier but Shift, which only types a capital.
pub fn recorded_chord(keystroke: &Keystroke) -> Option<String> {
    let key = keystroke.key.as_str();
    if matches!(
        key,
        "" | "shift" | "control" | "alt" | "platform" | "function"
    ) {
        return None;
    }
    let modifiers = Modifiers {
        function: false,
        ..keystroke.modifiers
    };
    let is_command_chord = modifiers.control || modifiers.alt || modifiers.platform;
    if !is_command_chord && !is_function_key(key) {
        return None;
    }
    // shortcut: on Russian Windows, Ctrl+Б and Ctrl+Shift+Б both arrive as "Б" with
    // Shift off, so Shift on a symbol key is lost; it needs the physical key from gpui.
    let key = match us_layout_key(key) {
        Some(us) => us.to_string(),
        None => key.to_ascii_lowercase(),
    };
    let chord = Keystroke {
        key,
        key_char: None,
        modifiers,
    }
    .unparse();
    is_valid_chord(&chord).then_some(chord)
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: Defaults = Defaults {
        is_mac: true,
        is_termius: false,
    };
    const OTHER: Defaults = Defaults {
        is_mac: false,
        ..MAC
    };
    const TERMIUS_MAC: Defaults = Defaults {
        is_termius: true,
        ..MAC
    };
    const TERMIUS_OTHER: Defaults = Defaults {
        is_termius: true,
        ..OTHER
    };
    const EVERY_DEFAULTS: [Defaults; 4] = [MAC, OTHER, TERMIUS_MAC, TERMIUS_OTHER];

    fn parse(chord: &str) -> Keystroke {
        Keystroke::parse(chord).unwrap()
    }

    fn overrides(pairs: &[(&str, Option<&str>)]) -> Overrides {
        pairs
            .iter()
            .map(|(id, chord)| (id.to_string(), chord.map(String::from)))
            .collect()
    }

    #[test]
    fn chords_read_the_platform_way() {
        assert_eq!(
            format_chord(&parse("cmd-shift-d"), true),
            "\u{21E7}\u{2318}D"
        );
        assert_eq!(
            format_chord(&parse("ctrl-cmd-s"), true),
            "\u{2303}\u{2318}S"
        );
        assert_eq!(format_chord(&parse("cmd-alt-t"), true), "\u{2325}\u{2318}T");
        assert_eq!(
            format_chord(&parse("cmd-backspace"), true),
            "\u{2318}\u{232B}"
        );
        assert_eq!(format_chord(&parse("f2"), true), "F2");
        assert_eq!(format_chord(&parse("ctrl-shift-d"), false), "Ctrl+Shift+D");
        assert_eq!(
            format_chord(&parse("ctrl-alt-shift-t"), false),
            "Ctrl+Alt+Shift+T"
        );
        assert_eq!(format_chord(&parse("ctrl-,"), false), "Ctrl+,");
        assert_eq!(format_chord(&parse("delete"), false), "Del");
        assert_eq!(format_chord(&parse("ctrl-tab"), false), "Ctrl+Tab");
        // A shifted symbol reads as the keys pressed.
        assert_eq!(format_chord(&parse("cmd-}"), true), "\u{21E7}\u{2318}]");
        assert_eq!(format_chord(&parse("ctrl->"), false), "Ctrl+Shift+.");
    }

    #[test]
    fn hints_leave_out_the_held_modifier() {
        assert_eq!(hint_label(&parse("cmd-t"), true).as_deref(), Some("T"));
        assert_eq!(
            hint_label(&parse("ctrl-cmd-s"), true).as_deref(),
            Some("\u{2303}S")
        );
        assert_eq!(
            hint_label(&parse("ctrl-shift-t"), false).as_deref(),
            Some("\u{21E7}T")
        );
        assert_eq!(hint_label(&parse("cmd-,"), true).as_deref(), Some(","));
        assert_eq!(
            hint_label(&parse("cmd-{"), true).as_deref(),
            Some("\u{21E7}[")
        );
        // Alt hides the hints, and a chord without the modifier has none.
        assert_eq!(hint_label(&parse("cmd-alt-t"), true), None);
        assert_eq!(hint_label(&parse("ctrl-shift-t"), true), None);
        assert_eq!(hint_label(&parse("f2"), false), None);
    }

    #[test]
    fn overrides_win_over_defaults_and_can_unbind() {
        let lock = command("app.lock").unwrap();
        let none = Overrides::new();
        assert_eq!(effective_chord(lock, &none, MAC), Some("cmd-l"));
        assert_eq!(effective_chord(lock, &none, OTHER), Some("ctrl-shift-l"));

        let custom = overrides(&[("app.lock", Some("cmd-shift-l"))]);
        assert_eq!(effective_chord(lock, &custom, MAC), Some("cmd-shift-l"));

        let unbound = overrides(&[("app.lock", None)]);
        assert_eq!(effective_chord(lock, &unbound, MAC), None);
        // Quit has no default off macOS.
        assert_eq!(
            effective_chord(command("app.quit").unwrap(), &none, OTHER),
            None
        );
    }

    #[test]
    fn setting_the_default_drops_the_override() {
        let lock = command("app.lock").unwrap();
        let mut stored = Overrides::new();
        set_override(&mut stored, lock, Some("cmd-shift-l".into()), MAC);
        assert_eq!(stored.get("app.lock"), Some(&Some("cmd-shift-l".into())));
        set_override(&mut stored, lock, Some("cmd-l".into()), MAC);
        assert!(stored.is_empty());
        set_override(&mut stored, lock, None, MAC);
        assert_eq!(stored.get("app.lock"), Some(&None));
    }

    fn conflict_ids(command: &Command, chord: &str, overrides: &Overrides) -> Vec<&'static str> {
        conflicts_in(command, chord, overrides, MAC)
            .iter()
            .map(|c| c.id)
            .collect()
    }

    #[test]
    fn conflicts_need_the_same_keys_where_both_run() {
        let lock = command("app.lock").unwrap();
        let none = Overrides::new();
        assert_eq!(conflict_ids(lock, "cmd-t", &none), ["app.new_host"]);
        // Modifier order does not matter.
        assert_eq!(conflict_ids(lock, "shift-cmd-t", &none), ["tabs.reopen"]);
        // A global chord also runs in the terminal and the file pane.
        assert_eq!(conflict_ids(lock, "cmd-k", &none), ["terminal.clear"]);
        assert_eq!(
            conflict_ids(lock, "cmd-f", &none),
            ["terminal.find", "files.filter", "hosts.search"]
        );
        // A second default chord is held too.
        assert_eq!(conflict_ids(lock, "f5", &none), ["files.transfer"]);
        assert!(conflict_ids(lock, "cmd-l", &none).is_empty());

        // The terminal and the file pane never have focus together.
        let find = command("terminal.find").unwrap();
        assert!(conflict_ids(find, "cmd-r", &none).is_empty());

        // An unbound command no longer holds its chord.
        let unbound = overrides(&[("app.new_host", None)]);
        assert!(conflict_ids(lock, "cmd-t", &unbound).is_empty());
    }

    #[test]
    fn fixed_bindings_are_built_in_where_they_run() {
        let fixed = [
            KeyBinding::new("cmd-shift-=", IncreaseFontSize, TERMINAL),
            KeyBinding::new("cmd-shift-=", Quit, Some("Input")),
        ];
        let wanted = parse("cmd-shift-=");
        let lock = command("app.lock").unwrap();
        let rename = command("files.rename").unwrap();
        assert!(is_built_in(lock, &wanted, &fixed));
        assert!(!is_built_in(rename, &wanted, &fixed));
        // Text field bindings do not count.
        assert!(!is_built_in(lock, &wanted, &fixed[1..]));
        // Our own bindings are conflicts, not built-in keys.
        let ours = [KeyBinding::new("cmd-shift-=", Quit, None).with_meta(REBINDABLE)];
        assert!(!is_built_in(lock, &wanted, &ours));
    }

    #[test]
    fn defaults_do_not_conflict() {
        for defaults in EVERY_DEFAULTS {
            for command in COMMANDS {
                for chord in command.default_chords(defaults) {
                    let others = conflicts_in(command, chord, &Overrides::new(), defaults);
                    let ids: Vec<_> = others.iter().map(|c| c.id).collect();
                    assert!(ids.is_empty(), "{} and {ids:?} share {chord}", command.id);
                }
            }
        }
    }

    #[test]
    fn the_termius_layout_has_its_keys_until_the_user_sets_others() {
        for (id, ..) in TERMIUS_CHORDS {
            assert!(command(id).is_some(), "{id}");
        }
        let palette = command("app.command_palette").unwrap();
        let none = Overrides::new();
        assert_eq!(effective_chord(palette, &none, MAC), Some("cmd-p"));
        assert_eq!(
            effective_chords(palette, &none, TERMIUS_MAC),
            ["cmd-k", "cmd-t", "cmd-p"]
        );
        let custom = overrides(&[("app.command_palette", Some("f9"))]);
        assert_eq!(effective_chords(palette, &custom, TERMIUS_MAC), ["f9"]);
    }

    #[test]
    fn every_default_binds() {
        let ids: std::collections::HashSet<_> = COMMANDS.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), COMMANDS.len(), "ids must be unique");
        for defaults in EVERY_DEFAULTS {
            for command in COMMANDS {
                for chord in command.default_chords(defaults) {
                    assert!(is_valid_chord(chord), "{chord}");
                    // gpui never reports Shift with a symbol key, so this would not fire.
                    let keystroke = parse(chord);
                    let mut chars = keystroke.key.chars();
                    let is_symbol = chars
                        .next()
                        .and_then(crate::ui::keyboard_layout::shifted_us_key)
                        .is_some()
                        && chars.next().is_none();
                    assert!(!(keystroke.modifiers.shift && is_symbol), "{chord}");
                }
            }
            // `KeyBinding::new` panics on a chord it cannot parse.
            assert!(!bindings(&Overrides::new(), defaults).is_empty());
        }
    }

    #[test]
    fn terminal_keys_are_flagged() {
        let lock = command("app.lock").unwrap();
        let rename = command("files.rename").unwrap();
        assert!(takes_terminal_key(lock, &parse("ctrl-r")));
        assert!(takes_terminal_key(lock, &parse("alt-b")));
        assert!(!takes_terminal_key(lock, &parse("ctrl-shift-r")));
        assert!(!takes_terminal_key(lock, &parse("ctrl-cmd-s")));
        assert!(!takes_terminal_key(lock, &parse("ctrl-alt-=")));
        assert!(takes_terminal_key(lock, &parse("shift-x")));
        assert!(takes_terminal_key(lock, &parse("f2")));
        assert!(!takes_terminal_key(lock, &parse("cmd-r")));
        // The file pane's keys never reach a terminal.
        assert!(!takes_terminal_key(rename, &parse("f2")));
    }

    #[test]
    fn recording_takes_chords_and_function_keys() {
        assert_eq!(
            recorded_chord(&parse("ctrl-shift-x")).as_deref(),
            Some("ctrl-shift-x")
        );
        assert_eq!(recorded_chord(&parse("f5")).as_deref(), Some("f5"));
        assert_eq!(recorded_chord(&parse("ctrl-К")).as_deref(), Some("ctrl-r"));
        assert_eq!(
            recorded_chord(&parse("shift-f5")).as_deref(),
            Some("shift-f5")
        );
        assert_eq!(recorded_chord(&parse("x")), None);
        // Shift alone types a capital.
        assert_eq!(recorded_chord(&parse("shift-l")), None);
        assert_eq!(recorded_chord(&parse("shift-up")), None);
        assert_eq!(recorded_chord(&parse("enter")), None);
        assert_eq!(recorded_chord(&parse("shift")), None);
        // gpui reports Shift+] as "}" with Shift off.
        assert_eq!(recorded_chord(&parse("cmd-}")).as_deref(), Some("cmd-}"));
    }

    #[test]
    fn russian_symbol_key_records_the_us_key() {
        // Windows reports the unshifted Russian key as a capital: this is Ctrl+,.
        assert_eq!(recorded_chord(&parse("ctrl-Б")).as_deref(), Some("ctrl-,"));
        assert_eq!(recorded_chord(&parse("ctrl-б")).as_deref(), Some("ctrl-,"));
    }

    #[test]
    fn file_pane_keys_follow_the_bindings() {
        let none = Overrides::new();
        let defaults = if IS_MAC { MAC } else { OTHER };
        let secondary = if IS_MAC { "cmd" } else { "ctrl" };
        let refresh = parse(&format!("{secondary}-r"));
        assert_eq!(
            pane_command_in(&refresh, &none, defaults),
            Some(PaneCommand::Refresh)
        );
        let russian = parse(&format!("{secondary}-к"));
        assert_eq!(
            pane_command_in(&russian, &none, defaults),
            Some(PaneCommand::Refresh)
        );
        // Shift+. arrives as ">" with Shift off.
        let hidden = parse(&format!("{secondary}->"));
        assert_eq!(
            pane_command_in(&hidden, &none, defaults),
            Some(PaneCommand::ToggleHidden)
        );
        assert_eq!(
            pane_command_in(&parse("f2"), &none, defaults),
            Some(PaneCommand::Rename)
        );

        let moved = overrides(&[("files.refresh", Some("f9")), ("files.rename", None)]);
        assert_eq!(pane_command_in(&refresh, &moved, defaults), None);
        assert_eq!(
            pane_command_in(&parse("f9"), &moved, defaults),
            Some(PaneCommand::Refresh)
        );
        assert_eq!(pane_command_in(&parse("f2"), &moved, defaults), None);
    }

    #[test]
    fn delete_and_transfer_keep_both_default_chords() {
        let none = Overrides::new();
        for defaults in [MAC, OTHER] {
            let secondary = if defaults.is_mac { "cmd" } else { "ctrl" };
            for (chord, wanted) in [
                ("delete".to_string(), PaneCommand::Delete),
                (format!("{secondary}-backspace"), PaneCommand::Delete),
                ("f5".to_string(), PaneCommand::Transfer),
                (format!("{secondary}-enter"), PaneCommand::Transfer),
            ] {
                assert_eq!(
                    pane_command_in(&parse(&chord), &none, defaults),
                    Some(wanted)
                );
            }
        }
        // A chord of the user's own replaces both.
        let moved = overrides(&[("files.delete", Some("f8"))]);
        assert_eq!(pane_command_in(&parse("delete"), &moved, MAC), None);
        // Taking one chord away keeps the other.
        let mut stored = Overrides::new();
        let transfer = command("files.transfer").unwrap();
        take_chord(&mut stored, transfer, "f5", MAC);
        assert_eq!(
            stored.get("files.transfer"),
            Some(&Some("cmd-enter".into()))
        );
        assert_eq!(pane_command_in(&parse("f5"), &stored, MAC), None);
        assert_eq!(
            pane_command_in(&parse("cmd-enter"), &stored, MAC),
            Some(PaneCommand::Transfer)
        );
        // A command with one chord loses its shortcut.
        let refresh = command("files.refresh").unwrap();
        take_chord(&mut stored, refresh, "cmd-r", MAC);
        assert_eq!(stored.get("files.refresh"), Some(&None));
        // Labels show the first one.
        let delete = command("files.delete").unwrap();
        assert_eq!(effective_chord(delete, &none, MAC), Some("cmd-backspace"));
    }
}
