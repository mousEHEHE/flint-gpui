//! The macOS menu bar. Every item runs an action that a shortcut or a view
//! already handles; the chords shown come from the keymap, so a rebind only
//! needs the menu to be built again.

use gpui::{actions, App, Menu, MenuItem, SystemMenuType};

use crate::i18n::{tr, tr_in};
use crate::ui::app_view::{
    CloseTab, DecreaseUiScale, IncreaseUiScale, JoinTerminals, LockVault, NewConnection,
    NewTerminal, NextTab, NextTerminalTab, OpenLocalTerminal, PrevTab, PrevTerminalTab, Quit,
    ReopenClosedTab, ResetUiScale, SplitLocalTerminal, SplitTerminal, ToggleCommandPalette,
    ToggleServerPanel, ToggleSettings, ToggleSftpPane, ToggleSidebar,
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
    #[cfg(target_os = "macos")]
    name_window_menu(tr_in("menu", "Window"));
}

/// gpui knows the menu that lists the open windows by its English title only.
#[cfg(target_os = "macos")]
fn name_window_menu(title: &str) {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send, MainThreadMarker};
    use objc2_foundation::NSString;

    // AppKit may only be touched from the main thread; tests run elsewhere.
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: plain AppKit calls on the main thread; nil comes back as `None`.
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let bar: Option<Retained<AnyObject>> = msg_send![&*app, mainMenu];
        let Some(bar) = bar else { return };
        let title = NSString::from_str(title);
        let item: Option<Retained<AnyObject>> = msg_send![&*bar, itemWithTitle: &*title];
        let Some(item) = item else { return };
        let menu: Option<Retained<AnyObject>> = msg_send![&*item, submenu];
        let _: () = msg_send![&*app, setWindowsMenu: menu.as_deref()];
    }
}

fn menus() -> Vec<Menu> {
    vec![
        Menu::new("Flint").items([
            MenuItem::action(tr("About Flint"), About),
            MenuItem::separator(),
            MenuItem::action(tr("Settings…"), ToggleSettings),
            MenuItem::action(tr("Lock Vault"), LockVault),
            MenuItem::separator(),
            MenuItem::os_submenu(tr_in("menu", "Services"), SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(tr("Hide Flint"), Hide),
            MenuItem::action(tr("Hide Others"), HideOthers),
            MenuItem::action(tr("Show All"), ShowAll),
            MenuItem::separator(),
            MenuItem::action(tr("Quit Flint"), Quit),
        ]),
        Menu::new(tr("File")).items([
            MenuItem::action(tr("New Host"), NewConnection),
            MenuItem::action(tr("New Terminal Tab"), NewTerminal),
            MenuItem::action(tr("New Local Terminal"), OpenLocalTerminal),
            MenuItem::separator(),
            MenuItem::action(tr("Close Tab"), CloseTab),
            MenuItem::action(tr("Reopen Closed Tab"), ReopenClosedTab),
        ]),
        Menu::new(tr_in("menu", "Edit")).items([
            MenuItem::action(tr("Copy"), CopySelection),
            MenuItem::action(tr("Paste"), Paste),
            MenuItem::action(tr("Select All"), SelectAll),
            MenuItem::separator(),
            MenuItem::action(tr("Find…"), ToggleSearch),
        ]),
        Menu::new(tr("View")).items([
            MenuItem::action(tr("Show or Hide Sidebar"), ToggleSidebar),
            MenuItem::action(tr("Show or Hide Server Panel"), ToggleServerPanel),
            MenuItem::action(tr("Show or Hide Files"), ToggleSftpPane),
            MenuItem::separator(),
            MenuItem::action(tr("Split Terminal"), SplitTerminal),
            MenuItem::action(tr("Join Terminals"), JoinTerminals),
            MenuItem::action(tr("Local Terminal Beside"), SplitLocalTerminal),
            MenuItem::separator(),
            MenuItem::action(tr("Zoom In"), IncreaseUiScale),
            MenuItem::action(tr("Zoom Out"), DecreaseUiScale),
            MenuItem::action(tr("Actual Size"), ResetUiScale),
            MenuItem::separator(),
            MenuItem::action(tr("Command Palette…"), ToggleCommandPalette),
            MenuItem::action(tr("Enter Full Screen"), ToggleFullscreen),
        ]),
        Menu::new(tr_in("menu", "Window")).items([
            MenuItem::action(tr("Minimize"), Minimize),
            MenuItem::action(tr_in("menu", "Zoom"), ZoomWindow),
            MenuItem::separator(),
            MenuItem::action(tr("Next Tab"), NextTab),
            MenuItem::action(tr("Previous Tab"), PrevTab),
            MenuItem::action(tr("Next Terminal Tab"), NextTerminalTab),
            MenuItem::action(tr("Previous Terminal Tab"), PrevTerminalTab),
        ]),
        Menu::new(tr_in("menu", "Help")).items([
            MenuItem::action(tr("Keyboard Shortcuts"), ShowShortcuts),
            MenuItem::action(tr("Send Feedback…"), SendFeedback),
        ]),
    ]
}
