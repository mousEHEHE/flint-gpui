//! The Dock icon of the running app, picked in Settings.

use std::sync::atomic::{AtomicU8, Ordering};

use gpui::App;

use crate::preferences::{AppIcon, Preferences};

/// The icon showing now, as `AppIcon as u8`. The app starts with the bundled one.
static APPLIED: AtomicU8 = AtomicU8::new(AppIcon::Auto as u8);

/// The picture for a choice; Auto shows the stone, as the bundle icon has no file here.
pub fn asset_path(icon: AppIcon) -> &'static str {
    match icon {
        AppIcon::Auto => "app-icon/auto.png",
        AppIcon::Graphite => "app-icon/graphite.png",
        AppIcon::Night => "app-icon/night.png",
        AppIcon::Light => "app-icon/light.png",
    }
}

/// Sets the Dock icon for the current preference.
pub fn apply(cx: &App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let icon = Preferences::app_icon(cx);
    if APPLIED.swap(icon as u8, Ordering::Relaxed) == icon as u8 {
        return;
    }
    if icon == AppIcon::Auto {
        set_dock_icon(None);
        return;
    }
    let path = asset_path(icon);
    match cx.asset_source().load(path) {
        Ok(Some(png)) => set_dock_icon(Some(&png)),
        Ok(None) => tracing::warn!(path, "app icon is not among the assets"),
        Err(e) => tracing::warn!(?e, path, "failed to load the app icon"),
    }
}

/// `None` restores the bundle icon, which macOS 26 tints with the appearance.
#[cfg(target_os = "macos")]
fn set_dock_icon(png: Option<&[u8]>) {
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send, MainThreadMarker};
    use objc2_foundation::NSData;

    // AppKit may only be touched from the main thread; tests run elsewhere.
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: plain AppKit calls on the main thread with live objects.
    unsafe {
        let image: Option<Retained<AnyObject>> = match png {
            Some(png) => {
                let data = NSData::with_bytes(png);
                let image: Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
                let image: Option<Retained<AnyObject>> = msg_send![image, initWithData: &*data];
                if image.is_none() {
                    tracing::warn!("NSImage could not read the app icon");
                    return;
                }
                image
            }
            None => None,
        };
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![&*app, setApplicationIconImage: image.as_deref()];
    }
}

#[cfg(not(target_os = "macos"))]
fn set_dock_icon(_png: Option<&[u8]>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_choice_has_its_own_picture() {
        assert_eq!(asset_path(AppIcon::Auto), "app-icon/auto.png");
        assert_eq!(asset_path(AppIcon::Night), "app-icon/night.png");
    }
}
