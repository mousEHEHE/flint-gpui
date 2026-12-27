//! The tile in front of a host: the mark of the system it runs, tinted in
//! that system's colour, with a dot on its corner while a session is open.

use gpui::prelude::*;
use gpui::{div, svg, AnyElement, Hsla};

use crate::theme;
use crate::ui::rems_from_px;

/// How strong the system's colour is under its mark.
const TILE_TINT: f32 = 0.17;
/// On the light theme a mark is never lighter than this, so the pale brand
/// colours (the penguin's yellow, Alma's green) keep 3:1 against their tile.
const LIGHT_GLYPH_MAX_LIGHTNESS: f32 = 0.3;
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
    let (tile, glyph, icon) = match os.and_then(distro_mark) {
        Some(mark) => {
            let color: Hsla = gpui::rgb(mark.color).into();
            (
                color.opacity(TILE_TINT),
                glyph_color(color, theme::is_light()),
                mark.icon,
            )
        }
        None => (theme::field(), theme::text_dim(), "icons/server.svg"),
    };

    div()
        .relative()
        .flex_none()
        .size(rems_from_px(tile_size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px((tile_size / 4.).round()))
        .bg(tile)
        .child(
            svg()
                .path(icon)
                .size(rems_from_px((tile_size * 0.54).round()))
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
fn brand_glyph_color(os: Option<&str>) -> Option<Hsla> {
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
fn glyph_color(color: Hsla, is_light: bool) -> Hsla {
    let l = if is_light {
        color.l.min(LIGHT_GLYPH_MAX_LIGHTNESS)
    } else {
        color.l + (1. - color.l) * 0.2
    };
    Hsla { l, ..color }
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

    /// `tint` at `alpha` over the opaque `ground`.
    fn blend(tint: Hsla, alpha: f32, ground: Hsla) -> Hsla {
        let (t, g) = (gpui::Rgba::from(tint), gpui::Rgba::from(ground));
        let mix = |a: f32, b: f32| a * alpha + b * (1. - alpha);
        gpui::Rgba {
            r: mix(t.r, g.r),
            g: mix(t.g, g.g),
            b: mix(t.b, g.b),
            a: 1.,
        }
        .into()
    }

    /// Marks are graphics, so they need 3:1 against their tile, which sits
    /// on the host card (`card` of each theme).
    #[test]
    fn every_mark_reads_against_its_tile_on_both_themes() {
        for (is_light, card) in [(false, 0x272A32), (true, 0xF7F8FA)] {
            let card: Hsla = gpui::rgb(card).into();
            for (name, mark) in MARKS {
                let color: Hsla = gpui::rgb(mark.color).into();
                let tile = blend(color, TILE_TINT, card);
                let glyph = glyph_color(color, is_light);
                let (a, b) = (luminance(glyph), luminance(tile));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    ratio >= 3.,
                    "{name} on the {} theme is {ratio:.2}:1",
                    if is_light { "light" } else { "dark" }
                );
            }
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
