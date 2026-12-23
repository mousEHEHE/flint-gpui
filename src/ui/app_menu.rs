//! The macOS menu bar. Every item runs an action that a shortcut or a view
//! already handles; the chords shown come from the keymap, so a rebind only
//! needs the menu to be built again.

use gpui::{actions, App, Menu, MenuItem, SystemMenuType};

use crate::ui::app_view::{
    CloseTab, DecreaseUiScale, IncreaseUiScale, LockVault, NewConnection, NewTerminal, NextTab,
    NextTerminalTab, OpenLocalTerminal, PrevTab, PrevTerminalTab, Quit, ReopenClosedTab,
    ResetUiScale, SplitLocalTerminal, SplitTerminal, ToggleCommandPalette, ToggleServerPanel,
    ToggleSettings, ToggleSftpPane, ToggleSidebar,
};
use crate::ui::terminal_search::ToggleSearch;
use crate::ui::terminal_view::{CopySelection, Paste, SelectAll};

actions!(
    app_menu,
    [
        About,
        ShowShortcuts,
        SendFeedback,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        ZoomWindow,
        ToggleFullscreen
    ]
);

pub fn init(cx: &mut App) {
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| on_active_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &ZoomWindow, cx| on_active_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ToggleFullscreen, cx| {
        on_active_window(cx, |window| window.toggle_fullscreen())
    });
}

fn on_active_window(cx: &mut App, run: impl FnOnce(&mut gpui::Window)) {
    let Some(handle) = cx.active_window() else {
        return;
    };
    handle.update(cx, |_, window, _| run(window)).ok();
}

pub fn set(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.set_menus(menus());
}

fn menus() -> Vec<Menu> {
    vec![
        Menu::new("Flint").items([
            MenuItem::action("About Flint", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", ToggleSettings),
            MenuItem::action("Lock Vault", LockVault),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Flint", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Flint", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Host", NewConnection),
            MenuItem::action("New Terminal Tab", NewTerminal),
            MenuItem::action("New Local Terminal", OpenLocalTerminal),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Copy", CopySelection),
            MenuItem::action("Paste", Paste),
            MenuItem::action("Select All", SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find…", ToggleSearch),
        ]),
        Menu::new("View").items([
            MenuItem::action("Show or Hide Sidebar", ToggleSidebar),
            MenuItem::action("Show or Hide Server Panel", ToggleServerPanel),
            MenuItem::action("Show or Hide Files", ToggleSftpPane),
            MenuItem::separator(),
            MenuItem::action("Split or Join Terminals", SplitTerminal),
            MenuItem::action("Local Terminal Beside", SplitLocalTerminal),
            MenuItem::separator(),
            MenuItem::action("Zoom In", IncreaseUiScale),
            MenuItem::action("Zoom Out", DecreaseUiScale),
            MenuItem::action("Actual Size", ResetUiScale),
            MenuItem::separator(),
            MenuItem::action("Command Palette…", ToggleCommandPalette),
            MenuItem::action("Enter Full Screen", ToggleFullscreen),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", ZoomWindow),
            MenuItem::separator(),
            MenuItem::action("Next Tab", NextTab),
            MenuItem::action("Previous Tab", PrevTab),
            MenuItem::action("Next Terminal Tab", NextTerminalTab),
            MenuItem::action("Previous Terminal Tab", PrevTerminalTab),
        ]),
        Menu::new("Help").items([
            MenuItem::action("Keyboard Shortcuts", ShowShortcuts),
            MenuItem::action("Send Feedback…", SendFeedback),
        ]),
    ]
}
