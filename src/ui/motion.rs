//! Pieces of the app's few decorative movements: one thing leaves smaller and
//! fainter, another grows in. Nothing moves under the system's reduced motion.

use std::time::Duration;

use gpui::{
    point, size, App, Bounds, ContentMask, Context, Hsla, Pixels, Point, SharedString, Task,
    TransformationMatrix, Window,
};

/// The size a thing leaves with and comes in from.
const SMALL: f32 = 0.5;

/// Starts and stops softly, without the kink `ease_in_out` has halfway.
pub fn ease_sine(t: f32) -> f32 {
    (1. - (t.clamp(0., 1.) * std::f32::consts::PI).cos()) / 2.
}

/// How far the part of a movement from `start` to `end` is at `now`, eased.
pub fn part(now: f32, start: f32, end: f32) -> f32 {
    ease_sine((now - start) / (end - start))
}

/// The size of a thing that is there by `presence`, from 0 to 1.
pub fn scale(presence: f32) -> f32 {
    SMALL + (1. - SMALL) * presence
}

struct Steps {
    count: usize,
    _task: Task<()>,
}

impl Steps {
    fn new(first: Duration, period: Duration, cx: &mut Context<Self>) -> Self {
        let task = cx.spawn(async move |this, cx| {
            let mut pause = first;
            loop {
                cx.background_executor().timer(pause).await;
                pause = period;
                if !crate::shell::is_window_visible() {
                    continue;
                }
                let stepped = this.update(cx, |this, cx| {
                    if !cx.reduce_motion() {
                        this.count += 1;
                        cx.notify();
                    }
                });
                if stepped.is_err() {
                    break;
                }
            }
        });
        Self {
            count: 0,
            _task: task,
        }
    }
}

/// How many times a movement that repeats has begun. It redraws the view on
/// each, and stops while the window is hidden.
pub fn steps(
    id: &'static str,
    first: Duration,
    period: Duration,
    window: &mut Window,
    cx: &mut App,
) -> usize {
    let steps = window.use_keyed_state(id, cx, |_, cx| Steps::new(first, period, cx));
    steps.read(cx).count
}

/// Paints a square SVG around `middle`, by parts of a pixel: gpui rounds an element
/// to whole pixels on every frame, so one that grows or slides trembles. The outermost
/// pixels are cut off: between whole pixels they would take in the edge of whatever
/// lies next to it in gpui's texture. So the SVG needs clear space around it.
#[allow(clippy::too_many_arguments)]
pub fn paint_picture(
    middle: Point<Pixels>,
    side: Pixels,
    path: SharedString,
    data: &[u8],
    scale: f32,
    color: Hsla,
    window: &mut Window,
    cx: &App,
) {
    let factor = window.scale_factor();
    let side = window.pixel_snap(side);
    // Next to where it shows: gpui drops a picture whose own box is outside the mask.
    let bounds = Bounds::new(
        window.pixel_snap_point(middle - point(side / 2., side / 2.)),
        size(side, side),
    );
    let transformation = TransformationMatrix::unit()
        .translate(middle.scale(factor))
        .scale(size(scale, scale))
        .translate(bounds.center().scale(-factor));
    let shown = side * scale - gpui::px(4. / factor);
    let shown = Bounds::centered_at(middle, size(shown, shown));
    window.with_content_mask(Some(ContentMask { bounds: shown }), |window| {
        if let Err(e) = window.paint_svg(bounds, path, Some(data), transformation, color, cx) {
            tracing::warn!(error = %e, "failed to paint a moving picture");
        }
    });
}

/// An icon's side together with the clear space [`load_icon`] puts around it.
pub const ICON_WITH_MARGIN: f32 = 1.5;
/// The box every icon that moves is drawn in.
pub const ICON_BOX: &str = r#"viewBox="0 0 24 24""#;

/// The app's own icon at `path`, drawn 24 by 24, with clear space around it.
pub fn load_icon(path: &str, cx: &App) -> Vec<u8> {
    let file = cx.asset_source().load(path).ok().flatten();
    String::from_utf8_lossy(&file.unwrap_or_default())
        .replacen(ICON_BOX, r#"viewBox="-6 -6 36 36""#, 1)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_a_movement_waits_for_its_start_and_stays_at_its_end() {
        assert_eq!(part(0.1, 0.2, 0.6), 0.);
        assert!((part(0.4, 0.2, 0.6) - 0.5).abs() < 1e-6);
        assert_eq!(part(0.9, 0.2, 0.6), 1.);
        assert_eq!((scale(0.), scale(1.)), (0.5, 1.));
    }
}
