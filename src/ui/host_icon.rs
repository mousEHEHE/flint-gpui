//! The tile in front of a host: the mark of the system it runs on that
//! system's colour, with a dot on its corner while a session is open.

use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, point, svg, Animation, AnimationExt as _,
    AnyElement, App, Bounds, Hsla, Pixels, Point, SharedString, Window,
};

use crate::theme;
use crate::ui::{motion, rems_from_px};

/// Clear space around a moving tile, see [`motion::paint_picture`].
const TILE_MARGIN: f32 = 4.;
/// How much darker a tile is at its bottom. Lighter at the top would take contrast
/// from a white mark.
const TILE_SHADE: f32 = 0.16;
/// A white mark needs this much contrast, so the tile under it gets darker until it has it.
const MARK_MIN_CONTRAST: f32 = 3.;
/// Below this the colour is a bright yellow or green: darker it would be brown, so its
/// mark is dark instead.
const WHITE_MARK_MIN_CONTRAST: f32 = 1.9;
/// A bare mark on the light theme needs this much against its darkest pane, and a
/// little more, for the fill of a selected row.
const LIGHT_GLYPH_MIN_CONTRAST: f32 = 3.4;
const LIGHT_PANE: u32 = 0xECEEF3;
/// A mark below this saturation reads as grey, so less of it would not show.
const GREY_SATURATION: f32 = 0.15;

/// The mark for a detected OS and the colour it is tinted with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DistroMark {
    pub icon: &'static str,
    /// 0xRRGGBB. Mostly the brand colour; the few brands drawn near-black
    /// get a lighter one. `glyph_color` adapts it to the theme.
    pub color: u32,
}

/// Checked in order, against the lowercased OS label. The first name found
/// wins, so names that contain others come first and plain "linux" is last.
const MARKS: &[(&str, DistroMark)] = &[
    ("ubuntu", mark("icons/distro/ubuntu.svg", 0xE95420)),
    // Not plain "mint": that is also in "Peppermint".
    ("linux mint", mark("icons/distro/linuxmint.svg", 0x86BE43)),
    ("raspbian", mark("icons/distro/raspberrypi.svg", 0xC7365F)),
    ("debian", mark("icons/distro/debian.svg", 0xD70A53)),
    ("almalinux", mark("icons/distro/almalinux.svg", 0x86DA2F)),
    ("centos", mark("icons/distro/centos.svg", 0x9C8CF2)),
    ("fedora", mark("icons/distro/fedora.svg", 0x51A2DA)),
    ("arch linux", mark("icons/distro/archlinux.svg", 0x1793D1)),
    ("alpine", mark("icons/distro/alpinelinux.svg", 0x2D9CDB)),
    ("rocky", mark("icons/distro/rockylinux.svg", 0x10B981)),
    ("red hat", mark("icons/distro/redhat.svg", 0xEE0000)),
    ("rhel", mark("icons/distro/redhat.svg", 0xEE0000)),
    ("suse", mark("icons/distro/opensuse.svg", 0x73BA25)),
    // SUSE Linux Enterprise reports itself as "SLES".
    ("sles", mark("icons/distro/opensuse.svg", 0x73BA25)),
    ("kali", mark("icons/distro/kalilinux.svg", 0x6C9CC9)),
    ("manjaro", mark("icons/distro/manjaro.svg", 0x35BF5C)),
    ("gentoo", mark("icons/distro/gentoo.svg", 0x8E7CC3)),
    ("nixos", mark("icons/distro/nixos.svg", 0x7EBAE4)),
    ("oracle", mark("icons/distro/oracle.svg", 0xE8423F)),
    ("freebsd", mark("icons/distro/freebsd.svg", 0xE0453F)),
    // `uname` on a Mac says Darwin.
    ("darwin", mark("icons/distro/apple.svg", 0xA2AAAD)),
    ("macos", mark("icons/distro/apple.svg", 0xA2AAAD)),
    ("linux", mark("icons/distro/linux.svg", 0xFCC624)),
];

const fn mark(icon: &'static str, color: u32) -> DistroMark {
    DistroMark { icon, color }
}

/// The mark for an OS label as the connection probe reports it, such as
/// "Ubuntu 24.04", "Debian GNU/Linux 12" or "Linux 6.1.0".
pub fn distro_mark(os: &str) -> Option<DistroMark> {
    let os = os.to_lowercase();
    MARKS
        .iter()
        .find(|(name, _)| os.contains(name))
        .map(|(_, mark)| *mark)
}

/// `ring` is the colour behind the tile: the status dot is cut out of the
/// tile's corner with it. The mark and the corners scale with `tile_size`.
pub fn host_icon(os: Option<&str>, is_connected: bool, ring: Hsla, tile_size: f32) -> AnyElement {
    let (tile, glyph, icon) = tile_look(os);

    div()
        .relative()
        .flex_none()
        .size(rems_from_px(tile_size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(tile_radius(tile_size)))
        .bg(linear_gradient(
            180.,
            linear_color_stop(tile, 0.),
            linear_color_stop(theme::mix(tile, gpui::black(), TILE_SHADE), 1.),
        ))
        .child(
            svg()
                .path(icon)
                .size(rems_from_px(glyph_size(tile_size)))
                .text_color(glyph),
        )
        .when(is_connected, |tile| {
            tile.child(
                div()
                    .absolute()
                    .right(rems_from_px(-2.))
                    .bottom(rems_from_px(-2.))
                    .size(rems_from_px(10.))
                    .rounded_full()
                    .bg(ring)
                    .flex()
                    .items_center()
                    .justify_center()
                    // A plate under the dot, not a border on it: gpui lets
                    // the dot's own colour show through a border's edge.
                    .child(
                        div()
                            .size(rems_from_px(6.))
                            .rounded_full()
                            .bg(theme::status_online()),
                    ),
            )
        })
        .into_any_element()
}

fn tile_radius(tile_size: f32) -> f32 {
    (tile_size / 4.).round()
}

fn glyph_size(tile_size: f32) -> f32 {
    (tile_size * 0.54).round()
}

/// The colours of the tile and its mark, and the mark.
fn tile_look(os: Option<&str>) -> (Hsla, Hsla, &'static str) {
    match os.and_then(distro_mark) {
        Some(mark) => {
            let (tile, glyph) = tile_colors(gpui::rgb(mark.color).into());
            (tile, glyph, mark.icon)
        }
        None => (theme::neutral_tile(), gpui::white(), "icons/server.svg"),
    }
}

fn tile_colors(brand: Hsla) -> (Hsla, Hsla) {
    let white = gpui::white();
    if theme::contrast(white, brand) < WHITE_MARK_MIN_CONTRAST {
        return (brand, gpui::rgb(0x1C1C1E).into());
    }
    let mut tile = brand;
    while theme::contrast(white, tile) < MARK_MIN_CONTRAST {
        tile.l *= 0.97;
    }
    (tile, white)
}

/// Neighbours differ in colour, also where the end meets the start.
const REEL: [&str; 8] = [
    "Ubuntu",
    "Debian",
    "Arch Linux",
    "Raspbian",
    "Linux Mint",
    "FreeBSD",
    "Fedora",
    "macOS",
];
const REEL_SHOWN: usize = 3;
const REEL_TILE: f32 = 28.;
/// Even, so that it has the same middle as the tile.
const REEL_GLYPH: f32 = 16.;
const REEL_PITCH: f32 = REEL_TILE + 8.;
const REEL_MOVE: Duration = Duration::from_millis(600);
const REEL_PERIOD: Duration = Duration::from_millis(1850);

/// Three systems in a row over the empty host list. Now and then the row moves
/// one place to the left: the first tile shrinks away, a new one grows in last.
#[derive(IntoElement)]
pub struct SystemReel;

/// For each of [`REEL`], its mark with clear space around it.
struct ReelMarks(Arc<[(SharedString, Vec<u8>)]>);

impl ReelMarks {
    fn load(cx: &App) -> Self {
        let marks = REEL.iter().map(|os| {
            let icon = tile_look(Some(os)).2;
            (moving_path(icon), motion::load_icon(icon, cx))
        });
        Self(marks.collect())
    }
}

/// The name gpui keeps the picture under, apart from the still icon's.
fn moving_path(icon: &str) -> SharedString {
    format!("motion/{icon}").into()
}

impl RenderOnce for SystemReel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let step = motion::steps("system-reel", REEL_PERIOD, REEL_PERIOD, window, cx);
        let marks = window.use_keyed_state("system-reel-marks", cx, |_, cx| ReelMarks::load(cx));
        let marks = marks.read(cx).0.clone();
        let row = div().h(rems_from_px(REEL_TILE)).w(rems_from_px(
            REEL_PITCH * (REEL_SHOWN - 1) as f32 + REEL_TILE,
        ));
        let Some(first) = step.checked_sub(1) else {
            return row.child(reel_row(0, 0., marks)).into_any_element();
        };
        row.with_animation(
            ("system-reel-move", step),
            Animation::new(REEL_MOVE).with_easing(motion::ease_sine),
            move |row, moved| row.child(reel_row(first, moved, marks.clone())),
        )
        .into_any_element()
    }
}

/// The row starting at `first`, `moved` (0 to 1) of the way to the next place.
fn reel_row(first: usize, moved: f32, marks: Arc<[(SharedString, Vec<u8>)]>) -> impl IntoElement {
    let paint = move |row: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
        let unit = row.size.height / REEL_TILE;
        for place in 0..=REEL_SHOWN {
            let presence = reel_presence(place, moved);
            if presence == 0. {
                continue;
            }
            let ix = (first + place) % REEL.len();
            let (path, mark) = &marks[ix];
            let middle = row.origin
                + point(
                    unit * ((place as f32 - moved) * REEL_PITCH + REEL_TILE / 2.),
                    unit * (REEL_TILE / 2.),
                );
            let tile = MovingTile {
                os: Some(REEL[ix]),
                size: REEL_TILE,
                glyph_size: REEL_GLYPH,
                presence,
                opacity: presence,
            };
            tile.paint(middle, unit, path.clone(), mark, window, cx);
        }
    };
    canvas(|_, _, _| (), paint).size_full()
}

/// A host's tile on its way in or out.
struct MovingTile<'a> {
    os: Option<&'a str>,
    size: f32,
    /// Even where the tile is, so that both have the same middle.
    glyph_size: f32,
    presence: f32,
    opacity: f32,
}

impl MovingTile<'_> {
    /// `unit` is how large a pixel of the sizes is on screen.
    fn paint(
        &self,
        middle: Point<Pixels>,
        unit: Pixels,
        path: SharedString,
        mark: &[u8],
        window: &mut Window,
        cx: &App,
    ) {
        let (tile, glyph, _) = tile_look(self.os);
        // Flat, so the middle of what the still tile has.
        let tile = theme::mix(tile, gpui::black(), TILE_SHADE / 2.);
        let (side, radius) = (self.size, tile_radius(self.size));
        let box_side = side + 2. * TILE_MARGIN;
        let plate = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-{TILE_MARGIN} -{TILE_MARGIN} {box_side} {box_side}"><rect width="{side}" height="{side}" rx="{radius}"/></svg>"#
        );
        let plate_path = format!("motion/plate-{side}").into();
        let glyph_side = self.glyph_size * motion::ICON_WITH_MARGIN;
        for (path, data, side, color) in [
            (plate_path, plate.as_bytes(), box_side, tile),
            (path, mark, glyph_side, glyph),
        ] {
            let color = color.opacity(self.opacity);
            let scale = motion::scale(self.presence);
            motion::paint_picture(middle, unit * side, path, data, scale, color, window, cx);
        }
    }
}

/// Paints a host's tile around `middle`, there by `presence`. `unit` is how large a
/// pixel of `tile_size` is on screen.
pub fn paint_moving_tile(
    os: Option<&str>,
    tile_size: f32,
    presence: f32,
    middle: Point<Pixels>,
    unit: Pixels,
    window: &mut Window,
    cx: &App,
) {
    if presence == 0. {
        return;
    }
    let icon = tile_look(os).2;
    let mark = motion::load_icon(icon, cx);
    let tile = MovingTile {
        os,
        size: tile_size,
        glyph_size: glyph_size(tile_size),
        presence,
        opacity: presence,
    };
    tile.paint(middle, unit, moving_path(icon), &mark, window, cx);
}

/// [`host_icon`] of a host that is coming into the list, there by `presence`. It only
/// grows: what it is on fades in as a whole.
pub fn arriving_host_icon(os: Option<&str>, tile_size: f32, presence: f32) -> impl IntoElement {
    let os = os.map(str::to_owned);
    let paint = move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
        let unit = bounds.size.height / tile_size;
        let (os, middle) = (os.as_deref(), bounds.center());
        let icon = tile_look(os).2;
        let mark = motion::load_icon(icon, cx);
        let tile = MovingTile {
            os,
            size: tile_size,
            glyph_size: glyph_size(tile_size),
            presence,
            opacity: 1.,
        };
        tile.paint(middle, unit, moving_path(icon), &mark, window, cx);
    };
    canvas(|_, _, _| (), paint)
        .flex_none()
        .size(rems_from_px(tile_size))
}

/// How much of the tile at `place` is there: the first goes, the one past the
/// end comes, the rest stay whole.
fn reel_presence(place: usize, moved: f32) -> f32 {
    match place {
        0 => 1. - moved,
        REEL_SHOWN => moved,
        _ => 1.,
    }
}

/// The system's mark alone, in one colour, for rows too quiet for a tile.
pub fn host_glyph(os: Option<&str>, size: f32, color: Hsla) -> gpui::Svg {
    let icon = os
        .and_then(distro_mark)
        .map_or("icons/server.svg", |mark| mark.icon);
    svg()
        .path(icon)
        .flex_none()
        .size(rems_from_px(size))
        .text_color(color)
}

/// The system's brand colour for a bare mark, adapted to the theme. `None`
/// for a host without a known system: it keeps the generic icon's own colour.
pub fn brand_glyph_color(os: Option<&str>) -> Option<Hsla> {
    let mark = os.and_then(distro_mark)?;
    Some(glyph_color(gpui::rgb(mark.color).into(), theme::is_light()))
}

/// The colour of a host's bare mark in the sidebar: full only while it is connected.
/// A mark without a colour of its own, such as Apple's grey, goes by the text colours.
pub fn sidebar_glyph_color(os: Option<&str>, is_connected: bool, is_colored: bool) -> Hsla {
    let brand = brand_glyph_color(os).filter(|color| is_colored && color.s > GREY_SATURATION);
    match brand {
        Some(color) if is_connected => color,
        Some(color) => muted(color),
        None if is_connected => theme::text(),
        None => theme::text_dim(),
    }
}

/// Half as colourful. The fade is for the light theme: its marks are so dark that
/// less colour alone hardly shows.
fn muted(color: Hsla) -> Hsla {
    Hsla {
        s: color.s * 0.5,
        a: color.a * 0.7,
        ..color
    }
}

/// The mark's colour on each theme: lifted toward white on the dark one so
/// the darker brands still read, and darkened on the light one so the pale
/// ones do.
fn glyph_color(mut color: Hsla, is_light: bool) -> Hsla {
    if is_light {
        let pane = gpui::rgb(LIGHT_PANE).into();
        while theme::contrast(color, pane) < LIGHT_GLYPH_MIN_CONTRAST {
            color.l *= 0.97;
        }
    } else {
        color.l += (1. - color.l) * 0.2;
    }
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon_for(os: &str) -> Option<&'static str> {
        distro_mark(os).map(|mark| mark.icon)
    }

    #[test]
    fn os_labels_from_the_probe_find_their_mark() {
        assert_eq!(icon_for("Ubuntu 24.04"), Some("icons/distro/ubuntu.svg"));
        assert_eq!(icon_for("ubuntu"), Some("icons/distro/ubuntu.svg"));
        assert_eq!(
            icon_for("AlmaLinux 8.10"),
            Some("icons/distro/almalinux.svg")
        );
        assert_eq!(
            icon_for("Rocky Linux 9.3"),
            Some("icons/distro/rockylinux.svg")
        );
        assert_eq!(icon_for("Darwin 23.1.0"), Some("icons/distro/apple.svg"));
    }

    #[test]
    fn every_mark_stands_out_on_its_tile() {
        for (name, mark) in MARKS {
            let (tile, glyph) = tile_colors(gpui::rgb(mark.color).into());
            let ratio = theme::contrast(glyph, tile);
            assert!(ratio >= MARK_MIN_CONTRAST, "{name}: {ratio:.2}");
        }
    }

    #[test]
    fn a_distro_wins_over_the_linux_in_its_name() {
        assert_eq!(
            icon_for("Debian GNU/Linux 12"),
            Some("icons/distro/debian.svg")
        );
        assert_eq!(
            icon_for("Linux Mint 21.3"),
            Some("icons/distro/linuxmint.svg")
        );
        assert_eq!(
            icon_for("Red Hat Enterprise Linux 9.2"),
            Some("icons/distro/redhat.svg")
        );
        assert_eq!(
            icon_for("Raspbian GNU/Linux 11"),
            Some("icons/distro/raspberrypi.svg")
        );
    }

    #[test]
    fn plain_linux_gets_the_penguin_and_the_rest_gets_nothing() {
        assert_eq!(
            icon_for("Linux 6.1.0-18-amd64"),
            Some("icons/distro/linux.svg")
        );
        assert_eq!(
            icon_for("Amazon Linux 2023"),
            Some("icons/distro/linux.svg")
        );
        assert_eq!(icon_for("SunOS 5.11"), None);
        assert_eq!(icon_for(""), None);
    }

    #[test]
    fn mint_and_sles_are_matched_by_their_own_names() {
        assert_eq!(
            icon_for("Linux Mint 22"),
            Some("icons/distro/linuxmint.svg")
        );
        assert_eq!(icon_for("Peppermint 11"), None);
        assert_eq!(icon_for("SLES 15.5"), Some("icons/distro/opensuse.svg"));
    }

    #[test]
    fn a_muted_mark_keeps_its_hue_at_half_the_saturation() {
        let orange = glyph_color(gpui::rgb(0xE95420).into(), false);
        let muted = muted(orange);
        assert_eq!((muted.h, muted.s), (orange.h, orange.s * 0.5));
    }

    fn luminance(color: Hsla) -> f32 {
        let rgba = gpui::Rgba::from(color);
        let channel = |c: f32| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(rgba.r) + 0.7152 * channel(rgba.g) + 0.0722 * channel(rgba.b)
    }

    /// Marks are graphics, so they need 3:1 against the page where they have no tile.
    #[test]
    fn every_bare_mark_reads_on_both_themes() {
        for (is_light, page) in [(false, 0x272A32), (true, LIGHT_PANE)] {
            let page: Hsla = gpui::rgb(page).into();
            for (name, mark) in MARKS {
                let color: Hsla = gpui::rgb(mark.color).into();
                let glyph = glyph_color(color, is_light);
                let (a, b) = (luminance(glyph), luminance(page));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    ratio >= 3.,
                    "{name} on the {} theme is {ratio:.2}:1",
                    if is_light { "light" } else { "dark" }
                );
            }
        }
    }

    /// A step ends on the picture the next one starts with, so nothing jumps.
    #[test]
    fn the_reel_shows_three_known_systems_at_rest() {
        for moved in [0., 1.] {
            let shown = (0..=REEL_SHOWN)
                .filter(|place| reel_presence(*place, moved) > 0.)
                .count();
            assert_eq!(shown, REEL_SHOWN);
        }
        for (ix, os) in REEL.iter().enumerate() {
            let next = REEL[(ix + 1) % REEL.len()];
            assert_ne!(icon_for(os).expect(os), icon_for(next).expect(next));
        }
        let generic = tile_look(None).2;
        for icon in MARKS.iter().map(|(_, mark)| mark.icon).chain([generic]) {
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets")
                .join(icon);
            let mark = std::fs::read_to_string(file).unwrap();
            assert!(
                mark.contains(motion::ICON_BOX),
                "{icon} needs another margin"
            );
        }
    }

    /// The app embeds `assets/`; a mark that is not there would be blank.
    #[test]
    fn every_mark_is_in_the_assets() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        for (name, mark) in MARKS {
            assert!(
                assets.join(mark.icon).exists(),
                "{name}: {} is missing",
                mark.icon
            );
        }
    }
}
