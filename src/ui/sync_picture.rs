//! What sync does, as a picture: a host appears in one window, goes through a
//! lock and appears in the other.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    canvas, div, point, Animation, AnimationExt as _, AnyElement, App, Bounds, Div, Hsla, Pixels,
    SharedString, Window,
};
use gpui_component::h_flex;

use crate::theme::ThemePreview;
use crate::ui::theme_preview::{self, HOST_ROW_HEIGHT, HOST_ROW_WIDTH};
use crate::ui::{host_icon, motion, rems_from_px};

const NEAR_WIDTH: f32 = 100.;
const FAR_WIDTH: f32 = 72.;
/// Between the windows: the lock in the middle, room for a tile on each side of it.
const WAY: f32 = 72.;
const LOCK: f32 = 16.;
const TILE: f32 = 18.;

const FIRST_PAUSE: Duration = Duration::from_millis(700);
const PERIOD: Duration = Duration::from_millis(4200);
/// How long one host takes, in seconds. The moments below are in it.
const TRIP: f32 = 2.5;
const OLD_LEAVES: (f32, f32) = (0., 0.35);
const NEW_APPEARS: (f32, f32) = (0.35, 0.8);
const GOES_TO_LOCK: (f32, f32) = (0.7, 1.4);
const LOCK_ANSWERS: (f32, f32) = (1.2, 1.7);
const COMES_FROM_LOCK: (f32, f32) = (1.4, 2.1);
const ARRIVES: (f32, f32) = (1.95, 2.4);
/// How much the lock grows when a host goes through it.
const LOCK_SWELL: f32 = 0.2;

/// The system of a host and the widths of its name and address, one trip each.
const HOSTS: [(&str, f32, f32); 3] = [
    ("Ubuntu", 24., 36.),
    ("Debian", 19., 30.),
    ("Arch Linux", 26., 34.),
];
/// Room around the row in its picture, which is square.
const ROW_MARGIN: f32 = 8.;
const ROW_SIDE: f32 = HOST_ROW_WIDTH + 2. * ROW_MARGIN;

/// The last host in a window's list.
#[derive(Clone)]
struct HostRow {
    name: Hsla,
    address: Hsla,
    icon_radius: f32,
    bar_radius: f32,
}

impl HostRow {
    fn new(theme: &ThemePreview) -> Self {
        let (icon_radius, bar_radius) = theme_preview::host_row_radii(theme);
        Self {
            name: theme.text,
            address: theme.dim,
            icon_radius,
            bar_radius,
        }
    }

    /// The host of trip `step`, there by `presence`.
    fn paint(
        &self,
        step: usize,
        presence: f32,
        row: Bounds<Pixels>,
        window: &mut Window,
        cx: &App,
    ) {
        if presence == 0. {
            return;
        }
        let (os, name, address) = HOSTS[step % HOSTS.len()];
        let icon = host_icon::brand_glyph_color(Some(os)).unwrap_or(self.name);
        let (icon_radius, bar_radius) = (self.icon_radius, self.bar_radius);
        let parts = [
            (0., 6., 6., icon_radius, icon),
            (11., name, 3., bar_radius, self.name),
            (46., address, 3., bar_radius, self.address),
        ];
        let side = row.size.height * (ROW_SIDE / HOST_ROW_HEIGHT);
        let top = (HOST_ROW_HEIGHT - ROW_SIDE) / 2.;
        for (x, width, height, radius, color) in parts {
            let y = (HOST_ROW_HEIGHT - height) / 2.;
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-{ROW_MARGIN} {top} {ROW_SIDE} {ROW_SIDE}"><rect x="{x}" y="{y}" width="{width}" height="{height}" rx="{radius}"/></svg>"#
            );
            let path = SharedString::from(format!("motion/sync-{x}-{width}-{height}-{radius}"));
            let (svg, scale) = (svg.as_bytes(), motion::scale(presence));
            let color = color.opacity(presence);
            motion::paint_picture(row.center(), side, path, svg, scale, color, window, cx);
        }
    }

    /// The host before leaves, the one of this trip comes in the time `arrives`.
    fn trip(self, id: &'static str, step: usize, arrives: (f32, f32)) -> AnyElement {
        moving(id, step, move |now, bounds, window, cx| {
            let old = 1. - part(now, OLD_LEAVES);
            self.paint(step.saturating_sub(1), old, bounds, window, cx);
            self.paint(step, part(now, arrives), bounds, window, cx);
        })
    }
}

/// `paint` gets the second of the trip that is on now.
fn moving(
    id: &'static str,
    step: usize,
    paint: impl Fn(f32, Bounds<Pixels>, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let picture = move |now: f32| {
        let paint = paint.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| paint(now, bounds, window, cx),
        )
        .size_full()
    };
    let slot = div().size_full();
    if step == 0 {
        return slot.child(picture(TRIP)).into_any_element();
    }
    slot.with_animation(
        (id, step),
        Animation::new(Duration::from_secs_f32(TRIP)),
        move |slot, t| slot.child(picture(t * TRIP)),
    )
    .into_any_element()
}

fn part(now: f32, (start, end): (f32, f32)) -> f32 {
    motion::part(now, start, end)
}

/// When the tile is whole and when it is gone again, in parts of its way: beside the
/// lock it is small, so it does not cover it.
const TO_LOCK: [f32; 3] = [0., 0.4, 0.85];
const FROM_LOCK: [f32; 3] = [0.15, 0.6, 1.];

/// How much of the tile is there: it grows out of one thing and shrinks into the next.
fn tile_presence(way: f32, [start, whole, end]: [f32; 3]) -> f32 {
    motion::part(way, start, whole) * (1. - motion::part(way, whole, end))
}

/// The host's tile on its way from window to window, and the lock it goes through.
fn way(step: usize) -> AnyElement {
    moving("sync-way", step, move |now, bounds, window, cx| {
        let unit = bounds.size.width / WAY;
        let os = Some(HOSTS[step % HOSTS.len()].0);
        for ((start, end), from, sizes) in [
            (GOES_TO_LOCK, 0., TO_LOCK),
            (COMES_FROM_LOCK, WAY / 2., FROM_LOCK),
        ] {
            // Even speed: the growing and shrinking already soften both ends.
            let way = ((now - start) / (end - start)).clamp(0., 1.);
            let x = unit * (from + way * WAY / 2.);
            let middle = point(bounds.left() + x, bounds.center().y);
            let presence = tile_presence(way, sizes);
            host_icon::paint_moving_tile(os, TILE, presence, middle, unit, window, cx);
        }
        let swell = (part(now, LOCK_ANSWERS) * std::f32::consts::PI).sin();
        motion::paint_picture(
            bounds.center(),
            unit * LOCK * motion::ICON_WITH_MARGIN,
            "motion/lock".into(),
            &motion::load_icon("icons/lock.svg", cx),
            1. + LOCK_SWELL * swell,
            crate::theme::accent(),
            window,
            cx,
        );
    })
}

/// How many hosts have gone through the picture.
pub fn trips(window: &mut Window, cx: &mut App) -> usize {
    motion::steps("sync-picture", FIRST_PAUSE, PERIOD, window, cx)
}

pub fn sync_picture(theme: &ThemePreview, step: usize) -> Div {
    let row = HostRow::new(theme);
    let near = row.clone().trip("sync-near", step, NEW_APPEARS);
    let far = row.trip("sync-far", step, ARRIVES);
    h_flex()
        .child(theme_preview::miniature_with(theme, NEAR_WIDTH, near))
        .child(
            div()
                .flex_none()
                .w(rems_from_px(WAY))
                .h(rems_from_px(TILE))
                .child(way(step)),
        )
        .child(theme_preview::miniature_with(theme, FAR_WIDTH, far))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trip_ends_with_the_host_in_both_windows_and_nothing_on_the_way() {
        assert!(PERIOD.as_secs_f32() > TRIP);
        for moments in [NEW_APPEARS, ARRIVES, OLD_LEAVES, LOCK_ANSWERS] {
            assert_eq!(part(TRIP, moments), 1.);
        }
        assert!(COMES_FROM_LOCK.1 <= TRIP);
        for sizes in [TO_LOCK, FROM_LOCK] {
            assert_eq!(tile_presence(0., sizes), 0.);
            assert_eq!(tile_presence(sizes[1], sizes), 1.);
            assert_eq!(tile_presence(1., sizes), 0.);
        }
    }
}
