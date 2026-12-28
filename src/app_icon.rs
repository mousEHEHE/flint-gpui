//! The Dock icon (macOS) or taskbar and window icon (Windows) of the running app, picked in Settings.

use std::borrow::Cow;
use std::future::Future;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use gpui::{App, Asset, ImageCacheError, Img, RenderImage, Styled as _, Window};

use crate::preferences::{AppIcon, Preferences};
use crate::ui::rems_from_px;

/// The icon showing now, as `AppIcon as u8`; Auto means the bundled one, before the first apply.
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

/// The icon Auto stands for in the current light or dark mode.
fn resolve(icon: AppIcon, is_light: bool) -> AppIcon {
    match icon {
        AppIcon::Auto if is_light => AppIcon::Light,
        AppIcon::Auto => AppIcon::Graphite,
        icon => icon,
    }
}

/// The picture of the icon that the app shows now.
pub fn current_path(cx: &App) -> &'static str {
    asset_path(resolve(Preferences::app_icon(cx), crate::theme::is_light()))
}

/// An icon to show inside the window. gpui skips pixels when it shrinks a large
/// file, which breaks the icon's thin edge, so it gets one of the exact size.
pub fn picture(path: &'static str, size: f32) -> Img {
    let size = rems_from_px(size);
    gpui::img(move |window: &mut Window, cx: &mut App| {
        let pixels = size.to_pixels(window.rem_size()) * window.scale_factor();
        window.use_asset::<ShrunkIcon>(&(path, f32::from(pixels).round() as u32), cx)
    })
    .size(size)
}

enum ShrunkIcon {}

impl Asset for ShrunkIcon {
    /// The path and the side in pixels.
    type Source = (&'static str, u32);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        (path, side): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let assets = cx.asset_source().clone();
        async move {
            let png: Cow<[u8]> = assets
                .load(path)
                .map_err(Arc::new)?
                .ok_or_else(|| ImageCacheError::Asset(path.into()))?;
            let icon = shrink(&png, side).map_err(|e| ImageCacheError::Image(Arc::new(e)))?;
            Ok(Arc::new(RenderImage::new(vec![image::Frame::new(icon)])))
        }
    }
}

/// The picture at `side` x `side`, in the BGRA order gpui takes.
fn shrink(png: &[u8], side: u32) -> image::ImageResult<image::RgbaImage> {
    let mut icon = image::load_from_memory(png)?.into_rgba32f();
    // Weighed by alpha, or the white of the clear pixels leaves a halo.
    for pixel in icon.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        pixel.0 = [r * a, g * a, b * a, a];
    }
    let filter = image::imageops::FilterType::Triangle;
    let mut icon = image::imageops::resize(&icon, side, side, filter);
    for pixel in icon.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let weight = a.max(f32::EPSILON);
        pixel.0 = [b / weight, g / weight, r / weight, a];
    }
    Ok(image::DynamicImage::ImageRgba32F(icon).into_rgba8())
}

/// Sets the app icon for the current preference; runs again on every mode change.
pub fn apply(cx: &App) {
    if !cfg!(any(target_os = "macos", windows)) {
        return;
    }
    let icon = resolve(Preferences::app_icon(cx), crate::theme::is_light());
    // Windows sets the icon per window, and the first call comes before the window exists.
    if APPLIED.swap(icon as u8, Ordering::Relaxed) == icon as u8 && cfg!(target_os = "macos") {
        return;
    }
    let path = asset_path(icon);
    match cx.asset_source().load(path) {
        Ok(Some(png)) => set_dock_icon(&png),
        Ok(None) => tracing::warn!(path, "app icon is not among the assets"),
        Err(e) => tracing::warn!(?e, path, "failed to load the app icon"),
    }
}

#[cfg(target_os = "macos")]
fn set_dock_icon(png: &[u8]) {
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
        let data = NSData::with_bytes(png);
        let image: Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
        let image: Option<Retained<AnyObject>> = msg_send![image, initWithData: &*data];
        let Some(image) = image else {
            tracing::warn!("NSImage could not read the app icon");
            return;
        };
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![&*app, setApplicationIconImage: &*image];
    }
}

#[cfg(windows)]
fn set_dock_icon(png: &[u8]) {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIcon, DestroyIcon, EnumThreadWindows, GetSystemMetrics, IsWindowVisible,
        SendMessageW, HICON, ICON_BIG, ICON_SMALL, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
        SYSTEM_METRICS_INDEX, WM_SETICON,
    };

    unsafe extern "system" fn collect(hwnd: HWND, windows: LPARAM) -> BOOL {
        // SAFETY: `windows` is the Vec passed to EnumThreadWindows below.
        let windows = unsafe { &mut *(windows.0 as *mut Vec<HWND>) };
        if unsafe { IsWindowVisible(hwnd) }.as_bool() {
            windows.push(hwnd);
        }
        true.into()
    }

    let image = match image::load_from_memory(png) {
        Ok(image) => image.to_rgba8(),
        Err(e) => return tracing::warn!(?e, "failed to decode the app icon"),
    };
    let make_icon = |width: SYSTEM_METRICS_INDEX, height: SYSTEM_METRICS_INDEX| {
        let (width, height) = unsafe { (GetSystemMetrics(width), GetSystemMetrics(height)) };
        let resized = image::imageops::resize(
            &image,
            width as u32,
            height as u32,
            image::imageops::FilterType::Lanczos3,
        );
        let mut bgra = resized.into_raw();
        bgra.chunks_exact_mut(4).for_each(|pixel| pixel.swap(0, 2));
        // 1 bit per pixel, each row padded to a WORD (a 20px icon at 125% is not a multiple of 16).
        let and_mask = vec![0u8; (width as usize).div_ceil(16) * 2 * height as usize];
        // SAFETY: both masks are sized for a width x height 32-bit icon.
        unsafe { CreateIcon(None, width, height, 1, 32, and_mask.as_ptr(), bgra.as_ptr()) }
    };

    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: gpui creates its windows on this (the main) thread; `collect` gets our Vec.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(collect),
            LPARAM(&mut windows as *mut Vec<HWND> as isize),
        );
    }
    if windows.is_empty() {
        return;
    }
    let (big, small) = match (
        make_icon(SM_CXICON, SM_CYICON),
        make_icon(SM_CXSMICON, SM_CYSMICON),
    ) {
        (Ok(big), Ok(small)) => (big, small),
        (big, small) => return tracing::warn!(?big, ?small, "failed to create the app icon"),
    };
    let mut old_icons = Vec::new();
    for hwnd in windows {
        for (kind, icon) in [(ICON_BIG, big), (ICON_SMALL, small)] {
            // SAFETY: a live window of this thread and an icon we own.
            let old =
                unsafe { SendMessageW(hwnd, WM_SETICON, WPARAM(kind as usize), LPARAM(icon.0)) };
            old_icons.push(old.0);
        }
    }
    // Only icons set here come back: gpui gives its icon to the window class, not WM_SETICON.
    old_icons.sort_unstable();
    old_icons.dedup();
    for old in old_icons
        .into_iter()
        .filter(|&old| old != 0 && old != big.0 && old != small.0)
    {
        // SAFETY: no window uses the old icon any more.
        let _ = unsafe { DestroyIcon(HICON(old)) };
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn set_dock_icon(_png: &[u8]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_choice_has_its_own_picture() {
        assert_eq!(asset_path(AppIcon::Auto), "app-icon/auto.png");
        assert_eq!(asset_path(AppIcon::Night), "app-icon/night.png");
    }

    #[test]
    fn a_shrunk_icon_keeps_its_colour_beside_clear_pixels() {
        let red_or_clear = |x, _| match x {
            0 => image::Rgba([255, 0, 0, 255]),
            _ => image::Rgba([255, 255, 255, 0]),
        };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_fn(2, 2, red_or_clear)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let icon = shrink(png.get_ref(), 1).unwrap();
        let [blue, green, red, alpha] = icon.get_pixel(0, 0).0;
        assert_eq!((blue, green, red), (0, 0, 255));
        assert!((120..=135).contains(&alpha));
    }

    #[test]
    fn auto_follows_the_mode() {
        assert_eq!(resolve(AppIcon::Auto, true), AppIcon::Light);
        assert_eq!(resolve(AppIcon::Auto, false), AppIcon::Graphite);
        assert_eq!(resolve(AppIcon::Night, true), AppIcon::Night);
    }
}
