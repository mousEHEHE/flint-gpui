//! Windows only: what gpui does not do for a window that is dragged around.

use std::cell::Cell;

use gpui::{Window, WindowBackgroundAppearance};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOVE};

thread_local! {
    static IS_DRAGGED: Cell<bool> = const { Cell::new(false) };
    static LAST_MOVE: Cell<Option<LPARAM>> = const { Cell::new(None) };
}

/// gpui redraws the whole window on every `WM_MOVE`, and the drag waits for it.
/// This gives gpui only the last one, once the window is let go.
pub fn keep_drag_smooth(window: &Window) {
    // SAFETY: a live window of this thread, and a procedure that lives as long as the app.
    let is_installed = unsafe { SetWindowSubclass(handle(window), Some(skip_moves), 1, 0) };
    if !is_installed.as_bool() {
        tracing::warn!("failed to watch the window moves");
    }
}

unsafe extern "system" fn skip_moves(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match message {
        WM_ENTERSIZEMOVE => IS_DRAGGED.set(true),
        WM_MOVE if IS_DRAGGED.get() => {
            LAST_MOVE.set(Some(lparam));
            return LRESULT(0);
        }
        WM_EXITSIZEMOVE => {
            IS_DRAGGED.set(false);
            if let Some(last) = LAST_MOVE.take() {
                // SAFETY: passes on the message that was held back above.
                unsafe { DefSubclassProc(window, WM_MOVE, WPARAM(0), last) };
            }
        }
        _ => {}
    }
    // SAFETY: the arguments are the ones Windows gave.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

/// gpui blurs with a call whose acrylic lags behind the mouse in a drag. Windows 11
/// 22H2 has one of its own without the lag; older systems refuse it and keep gpui's.
pub fn set_background(window: &Window, background: WindowBackgroundAppearance, is_light: bool) {
    let hwnd = handle(window);
    let is_blurred = background == WindowBackgroundAppearance::Blurred;
    if is_blurred && set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW.0) {
        // Opaque takes gpui's own acrylic off. Mica makes it draw see-through,
        // but also asks for the Mica backdrop, so ours is set again after it.
        window.set_background_appearance(WindowBackgroundAppearance::Opaque);
        window.set_background_appearance(WindowBackgroundAppearance::MicaBackdrop);
        set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW.0);
        // The backdrop is tinted for this mode; gpui sets the one of the system.
        set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL::from(!is_light).0);
        return;
    }
    set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE.0);
    window.set_background_appearance(background);
}

/// `false` when this Windows does not know the attribute.
fn set_attribute(window: HWND, attribute: DWMWINDOWATTRIBUTE, value: i32) -> bool {
    // SAFETY: every attribute used here takes four bytes, and `value` outlives the call.
    unsafe { DwmSetWindowAttribute(window, attribute, (&raw const value).cast(), 4) }.is_ok()
}

fn handle(window: &Window) -> HWND {
    HWND(crate::touch_id::parent_window(window))
}
