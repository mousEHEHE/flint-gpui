//! Where the window was when flint was last used.

use gpui::{point, px, size, App, Bounds, DisplayId, Pixels, Window, WindowBounds};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::preferences::Preferences;

pub const MIN_WIDTH: f32 = 920.;
pub const MIN_HEIGHT: f32 = 540.;
/// The strip at the top that moves the window.
const TITLE_HEIGHT: f32 = 44.;
/// How much of that strip must be on a display to grab it.
const GRAB_WIDTH: f32 = 120.;
/// No display is larger; a hand-edited file may say anything.
const MAX_EXTENT: f32 = 50_000.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WindowState {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

/// Position and size of the normal window, also while it is maximized or
/// fullscreen. On macOS the position counts from the corner of its display.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowPlacement {
    /// `None` where the system gives displays no lasting id.
    #[serde(default)]
    display: Option<Uuid>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    #[serde(default)]
    state: WindowState,
}

struct Display {
    uuid: Option<Uuid>,
    /// Without the menu bar and the dock.
    bounds: Bounds<Pixels>,
}

/// Keep where the window is now. Written to disk once it stops moving.
pub fn remember(window: &Window, cx: &mut App) {
    let bounds = window.window_bounds();
    let normal = bounds.get_bounds();
    let placement = WindowPlacement {
        display: window.display(cx).and_then(|display| display.uuid().ok()),
        x: normal.origin.x.into(),
        y: normal.origin.y.into(),
        width: normal.size.width.into(),
        height: normal.size.height.into(),
        state: match bounds {
            WindowBounds::Windowed(_) => WindowState::Normal,
            WindowBounds::Maximized(_) => WindowState::Maximized,
            WindowBounds::Fullscreen(_) => WindowState::Fullscreen,
        },
    };
    if Preferences::window_placement(cx) != Some(placement) {
        Preferences::update(cx, |prefs| prefs.window_placement = Some(placement));
    }
}

/// Where to open the window. `None` when nothing usable was saved.
pub fn restored(cx: &App) -> Option<(DisplayId, WindowBounds)> {
    let saved = Preferences::window_placement(cx)?;
    let connected = cx.displays();
    let displays: Vec<Display> = connected
        .iter()
        .map(|display| Display {
            uuid: display.uuid().ok(),
            bounds: display.visible_bounds(),
        })
        .collect();
    let (index, bounds) = place(&saved, &displays)?;
    Some((connected[index].id(), bounds))
}

/// The display and the bounds for `saved`. A window too large for its display
/// is shrunk into it. `None` when its display is gone, when its title bar
/// could not be grabbed, or when the values make no sense.
fn place(saved: &WindowPlacement, displays: &[Display]) -> Option<(usize, WindowBounds)> {
    let is_sane = |value: f32| value.is_finite() && value.abs() <= MAX_EXTENT;
    let numbers = [saved.x, saved.y, saved.width, saved.height];
    if !numbers.into_iter().all(is_sane) || saved.width < 1. || saved.height < 1. {
        return None;
    }
    let index = displays.iter().position(|display| match saved.display {
        Some(uuid) => display.uuid == Some(uuid),
        None => can_grab(saved, display.bounds),
    })?;
    let screen = displays[index].bounds;
    let (left, top) = (f32::from(screen.origin.x), f32::from(screen.origin.y));
    let (width, height) = (
        saved.width.min(screen.size.width.into()).max(MIN_WIDTH),
        saved.height.min(screen.size.height.into()).max(MIN_HEIGHT),
    );
    let is_shrunk = width < saved.width || height < saved.height;
    let (x, y) = if is_shrunk {
        let right = left + f32::from(screen.size.width) - width;
        let bottom = top + f32::from(screen.size.height) - height;
        // Not `clamp`: on a display below the smallest window right < left.
        (saved.x.min(right).max(left), saved.y.min(bottom).max(top))
    } else if can_grab(saved, screen) {
        (saved.x, saved.y)
    } else {
        return None;
    };
    let bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    let bounds = match saved.state {
        WindowState::Normal => WindowBounds::Windowed(bounds),
        WindowState::Maximized => WindowBounds::Maximized(bounds),
        WindowState::Fullscreen => WindowBounds::Fullscreen(bounds),
    };
    Some((index, bounds))
}

fn can_grab(saved: &WindowPlacement, screen: Bounds<Pixels>) -> bool {
    let (left, top) = (f32::from(screen.origin.x), f32::from(screen.origin.y));
    let right = left + f32::from(screen.size.width);
    let bottom = top + f32::from(screen.size.height);
    let shown = (saved.x + saved.width).min(right) - saved.x.max(left);
    shown >= GRAB_WIDTH && saved.y >= top - 1. && saved.y + TITLE_HEIGHT <= bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: Uuid = Uuid::from_u128(1);
    const DESK: Uuid = Uuid::from_u128(2);

    fn display(uuid: Uuid, x: f32, y: f32, width: f32, height: f32) -> Display {
        Display {
            uuid: Some(uuid),
            bounds: Bounds::new(point(px(x), px(y)), size(px(width), px(height))),
        }
    }

    fn saved(display: Uuid, x: f32, y: f32, width: f32, height: f32) -> WindowPlacement {
        WindowPlacement {
            display: Some(display),
            x,
            y,
            width,
            height,
            state: WindowState::Normal,
        }
    }

    fn numbers(placed: Option<(usize, WindowBounds)>) -> Option<(usize, [f32; 4])> {
        let (index, bounds) = placed?;
        let b = bounds.get_bounds();
        let numbers = [b.origin.x, b.origin.y, b.size.width, b.size.height];
        Some((index, numbers.map(f32::from)))
    }

    #[test]
    fn a_window_that_still_fits_opens_where_it_was() {
        let displays = [
            display(LAPTOP, 0., 25., 1440., 875.),
            display(DESK, 0., 0., 2560., 1440.),
        ];
        let placed = numbers(place(&saved(DESK, 300., 40., 1200., 800.), &displays));
        assert_eq!(placed, Some((1, [300., 40., 1200., 800.])));
    }

    #[test]
    fn a_missing_display_gives_nothing() {
        let displays = [display(LAPTOP, 0., 25., 1440., 875.)];
        assert_eq!(place(&saved(DESK, 10., 40., 1200., 800.), &displays), None);
        assert_eq!(place(&saved(DESK, 10., 40., 1200., 800.), &[]), None);
    }

    #[test]
    fn a_window_larger_than_its_display_is_shrunk_into_it() {
        let displays = [display(LAPTOP, 0., 25., 1440., 875.)];
        let placed = numbers(place(&saved(LAPTOP, 900., 300., 2000., 1200.), &displays));
        assert_eq!(placed, Some((0, [0., 25., 1440., 875.])));
        // Below the smallest window: that size, from the corner.
        let displays = [display(LAPTOP, 0., 0., 800., 500.)];
        let placed = numbers(place(&saved(LAPTOP, 50., 50., 1200., 800.), &displays));
        assert_eq!(placed, Some((0, [0., 0., 920., 540.])));
    }

    #[test]
    fn negative_coordinates_are_fine_while_the_title_bar_shows() {
        // A display to the left of the main one, as Windows counts.
        let displays = [
            display(LAPTOP, 0., 0., 1920., 1080.),
            display(DESK, -2560., -200., 2560., 1440.),
        ];
        let placed = numbers(place(&saved(DESK, -2400., -150., 1200., 800.), &displays));
        assert_eq!(placed, Some((1, [-2400., -150., 1200., 800.])));
        // Partly over the left edge.
        let displays = [display(LAPTOP, 0., 0., 1920., 1080.)];
        assert!(place(&saved(LAPTOP, -1000., 0., 1200., 800.), &displays).is_some());
        assert_eq!(
            place(&saved(LAPTOP, -1150., 0., 1200., 800.), &displays),
            None
        );
        assert_eq!(
            place(&saved(LAPTOP, 100., -60., 1200., 800.), &displays),
            None
        );
        assert_eq!(
            place(&saved(LAPTOP, 100., 1060., 1200., 800.), &displays),
            None
        );
    }

    #[test]
    fn without_a_display_id_the_position_decides() {
        let displays = [
            display(LAPTOP, 0., 0., 1920., 1080.),
            display(DESK, 1920., 0., 1920., 1080.),
        ];
        let mut placement = saved(LAPTOP, 2000., 10., 1200., 800.);
        placement.display = None;
        assert_eq!(
            place(&placement, &displays).map(|(index, _)| index),
            Some(1)
        );
    }

    #[test]
    fn nonsense_gives_nothing() {
        let displays = [display(LAPTOP, 0., 0., 1920., 1080.)];
        for (x, y, width, height) in [
            (f32::NAN, 0., 1200., 800.),
            (0., f32::INFINITY, 1200., 800.),
            (0., 0., 0., 800.),
            (0., 0., 1200., -800.),
            (0., 0., 1e9, 800.),
            (-1e9, 0., 1200., 800.),
        ] {
            assert_eq!(place(&saved(LAPTOP, x, y, width, height), &displays), None);
        }
        // Too small is only raised to the smallest window.
        let placed = numbers(place(&saved(LAPTOP, 0., 0., 300., 200.), &displays));
        assert_eq!(placed, Some((0, [0., 0., 920., 540.])));
    }

    #[test]
    fn maximized_and_fullscreen_keep_the_normal_size() {
        let displays = [display(LAPTOP, 0., 0., 1920., 1080.)];
        let mut placement = saved(LAPTOP, 10., 20., 1200., 800.);
        placement.state = WindowState::Fullscreen;
        let normal = Bounds::new(point(px(10.), px(20.)), size(px(1200.), px(800.)));
        assert_eq!(
            place(&placement, &displays),
            Some((0, WindowBounds::Fullscreen(normal)))
        );
        placement.state = WindowState::Maximized;
        assert_eq!(
            place(&placement, &displays),
            Some((0, WindowBounds::Maximized(normal)))
        );
    }
}
