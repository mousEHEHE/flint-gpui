//! The app palette.
//!
//! Every colour the app paints, and a few sizes, come from a theme file (see
//! `files`). The resolved dark and light palettes sit in two statics, and a
//! process-wide flag picks which one the zero-argument accessors below read.

mod files;

pub use files::{
    current_theme, open_themes_folder, themes_dir, write_new_theme, ThemeLibrary, DEFAULT_DARK,
    DEFAULT_LIGHT,
};

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use gpui::{
    linear_color_stop, linear_gradient, point, px, size, App, Background, BoxShadow, Hsla, Pixels,
    SharedString, Size, Window, WindowAppearance, WindowBackgroundAppearance,
};
use gpui_component::highlighter::HighlightTheme;
use gpui_component::theme::{Theme, ThemeMode, ThemeTokens};

use crate::preferences::{Pane, Preferences, ThemePreference, MAX_PANE_TRANSPARENCY};

/// Declares the palette once: each field with the token name a theme file
/// uses for it, so the struct, the parser and the export cannot drift apart.
macro_rules! palette {
    ($($field:ident = $token:literal,)*) => {
        /// One resolved theme. Built by `files`, never by hand.
        #[derive(Clone)]
        struct Palette {
            $($field: Hsla,)*
            sizes: Sizes,
            fonts: Fonts,
            /// Tokens that keep gpui-component's own colour.
            component_unset: Vec<&'static str>,
            terminal_xterm: &'static [(u8, u8, u8); 256],
            /// The theme's own alpha of sidebar, content, side panel and terminal.
            theme_pane_alpha: [f32; 4],
            on_screen: OnScreen,
        }

        /// Every colour token a theme file can set, in file order.
        const COLOR_TOKENS: &[&str] = &[$($token),*];

        impl Palette {
            fn empty() -> Self {
                Self {
                    $($field: gpui::transparent_black(),)*
                    sizes: Sizes::default(),
                    fonts: Fonts::default(),
                    component_unset: Vec::new(),
                    terminal_xterm: &[(0, 0, 0); 256],
                    theme_pane_alpha: [1.; 4],
                    on_screen: OnScreen::default(),
                }
            }

            fn color(&self, token: &str) -> Option<Hsla> {
                match token {
                    $($token => Some(self.$field),)*
                    _ => None,
                }
            }

            fn color_mut(&mut self, token: &str) -> Option<&mut Hsla> {
                match token {
                    $($token => Some(&mut self.$field),)*
                    _ => None,
                }
            }
        }
    };
}

palette! {
    // Surfaces. The first six are the see-through panes; translucency
    // moves their alpha toward opaque.
    window_background = "window.background",
    panel_background = "panel.background",
    surface = "surface",
    sidebar_background = "sidebar.background",
    list_background = "list.background",
    inspector_background = "inspector.background",
    surface_sunken = "surface.sunken",
    popover_background = "popover.background",
    modal_background = "modal.background",
    modal_rail = "modal.rail",
    modal_overlay = "modal.overlay",
    card_background = "card.background",
    field_background = "field.background",

    border = "border",
    border_focused = "border.focused",
    border_float = "border.float",
    seam = "seam",

    row_hover = "row.hover",
    row_selected = "row.selected",
    row_selected_hover = "row.selected.hover",

    text = "text",
    text_muted = "text.muted",
    text_dim = "text.dim",
    text_placeholder = "text.placeholder",
    text_editor = "text.editor",

    control_background = "control.background",
    control_hover = "control.hover",
    control_active = "control.active",
    switch_off = "switch.off",
    switch_thumb = "switch.thumb",

    button_primary_background = "button.primary.background",
    button_primary_hover = "button.primary.hover",
    button_primary_active = "button.primary.active",
    button_primary_text = "button.primary.text",

    accent = "accent",
    accent_hover = "accent.hover",
    accent_active = "accent.active",
    accent_text = "accent.text",
    accent_soft = "accent.soft",
    accent_soft_pressed = "accent.soft.pressed",

    selection = "selection",
    drop_target = "drop.target",
    scrollbar_thumb = "scrollbar.thumb",
    scrollbar_thumb_hover = "scrollbar.thumb.hover",
    inset_soft = "inset.soft",
    inset = "inset",
    search_match = "search.match",
    search_match_active = "search.match.active",
    shadow = "shadow",
    window_close_text = "window.close.text",

    status_offline = "status.offline",
    status_conflict = "status.conflict",
    run_failed = "run.failed",

    danger = "danger",
    danger_hover = "danger.hover",
    danger_active = "danger.active",
    danger_text = "danger.text",
    success = "success",
    success_hover = "success.hover",
    success_active = "success.active",
    success_text = "success.text",
    warning = "warning",
    warning_hover = "warning.hover",
    warning_active = "warning.active",
    warning_text = "warning.text",

    green_light = "green.light",
    blue_light = "blue.light",
    yellow = "yellow",
    yellow_light = "yellow.light",
    magenta = "magenta",
    magenta_light = "magenta.light",
    cyan = "cyan",
    cyan_light = "cyan.light",

    terminal_background = "terminal.background",
    terminal_foreground = "terminal.foreground",
    terminal_pane_background = "terminal.pane.background",
    ansi_black = "terminal.ansi.black",
    ansi_red = "terminal.ansi.red",
    ansi_green = "terminal.ansi.green",
    ansi_yellow = "terminal.ansi.yellow",
    ansi_blue = "terminal.ansi.blue",
    ansi_magenta = "terminal.ansi.magenta",
    ansi_cyan = "terminal.ansi.cyan",
    ansi_white = "terminal.ansi.white",
    ansi_bright_black = "terminal.ansi.bright_black",
    ansi_bright_red = "terminal.ansi.bright_red",
    ansi_bright_green = "terminal.ansi.bright_green",
    ansi_bright_yellow = "terminal.ansi.bright_yellow",
    ansi_bright_blue = "terminal.ansi.bright_blue",
    ansi_bright_magenta = "terminal.ansi.bright_magenta",
    ansi_bright_cyan = "terminal.ansi.bright_cyan",
    ansi_bright_white = "terminal.ansi.bright_white",

    // Built-in files leave these out; `FALLBACKS` fills them.
    focus_ring = "focus.ring",
    shadow_modal = "shadow.modal",
    shadow_float = "shadow.float",
    scrollbar_track = "scrollbar.track",
    titlebar_button_hover = "titlebar.button.hover",
    window_control_hover = "window.control.hover",
    window_close_background = "window.close.background",
    tabbar_background = "tabbar.background",
    tab_text = "tab.text",
    tab_hover = "tab.hover",
    tab_active_background = "tab.active.background",
    tab_active_hover = "tab.active.hover",
    tab_active_text = "tab.active.text",
    statusbar_background = "statusbar.background",
    statusbar_border = "statusbar.border",
    // Alpha 0 draws the cursor in the colours of the cell under it.
    terminal_cursor = "terminal.cursor",
    terminal_selection = "terminal.selection",
    button_danger_background = "button.danger.background",
    button_danger_hover = "button.danger.hover",
    button_danger_active = "button.danger.active",
    button_danger_text = "button.danger.text",
    button_info_background = "button.info.background",
    button_info_hover = "button.info.hover",
    button_info_active = "button.info.active",
    button_info_text = "button.info.text",
    button_success_background = "button.success.background",
    button_success_hover = "button.success.hover",
    button_success_active = "button.success.active",
    button_success_text = "button.success.text",
    button_warning_background = "button.warning.background",
    button_warning_hover = "button.warning.hover",
    button_warning_active = "button.warning.active",
    button_warning_text = "button.warning.text",
    chart_grid = "chart.grid",
    host_red = "host.red",
    host_orange = "host.orange",
    host_yellow = "host.yellow",
    host_green = "host.green",
    host_teal = "host.teal",
    host_blue = "host.blue",
    host_purple = "host.purple",
    host_pink = "host.pink",
}

pub const HOST_COLOR_COUNT: usize = 8;

/// Where a token a theme file leaves out gets its value.
#[derive(Clone, Copy, Debug)]
enum Fallback {
    /// Another token of the same group.
    Token(&'static str),
    Color(u32),
    /// Dark, then light.
    ColorByAppearance(u32, u32),
    Size(f32),
    /// Dark, then light.
    SizeByAppearance(f32, f32),
    /// gpui-component's own colour stays.
    Component,
}

/// Every token here may be left out of a theme file, so a file written before
/// it existed still renders as it did. A source comes before what copies it.
const FALLBACKS: &[(&str, Fallback)] = &[
    ("focus.ring", Fallback::Token("accent")),
    ("shadow.modal", Fallback::Token("shadow")),
    ("shadow.float", Fallback::Token("shadow")),
    ("scrollbar.track", Fallback::Color(0x00000000)),
    ("titlebar.button.hover", Fallback::Token("row.hover")),
    ("window.control.hover", Fallback::Token("control.hover")),
    ("window.close.background", Fallback::Token("danger")),
    ("tabbar.background", Fallback::Color(0x00000000)),
    ("tab.text", Fallback::Token("text.muted")),
    ("tab.hover", Fallback::Token("row.hover")),
    ("tab.active.background", Fallback::Token("row.selected")),
    ("tab.active.hover", Fallback::Token("row.selected.hover")),
    ("tab.active.text", Fallback::Token("text")),
    ("statusbar.background", Fallback::Color(0x00000000)),
    ("statusbar.border", Fallback::Token("seam")),
    ("terminal.cursor", Fallback::Color(0x00000000)),
    ("terminal.selection", Fallback::Token("selection")),
    ("button.danger.background", Fallback::Token("danger")),
    ("button.danger.hover", Fallback::Token("danger.hover")),
    ("button.danger.active", Fallback::Token("danger.active")),
    ("button.danger.text", Fallback::Token("danger.text")),
    ("button.info.background", Fallback::Component),
    ("button.info.hover", Fallback::Component),
    ("button.info.active", Fallback::Component),
    ("button.info.text", Fallback::Component),
    ("button.success.background", Fallback::Component),
    ("button.success.hover", Fallback::Component),
    ("button.success.active", Fallback::Component),
    ("button.success.text", Fallback::Component),
    ("button.warning.background", Fallback::Component),
    ("button.warning.hover", Fallback::Component),
    ("button.warning.active", Fallback::Component),
    ("button.warning.text", Fallback::Component),
    ("chart.grid", Fallback::Component),
    (
        "host.red",
        Fallback::ColorByAppearance(0xF46A6EFF, 0xCF2F35FF),
    ),
    (
        "host.orange",
        Fallback::ColorByAppearance(0xF28B3CFF, 0xB85A00FF),
    ),
    (
        "host.yellow",
        Fallback::ColorByAppearance(0xE3B92EFF, 0x8F6C00FF),
    ),
    (
        "host.green",
        Fallback::ColorByAppearance(0x4CB868FF, 0x1F7F3CFF),
    ),
    (
        "host.teal",
        Fallback::ColorByAppearance(0x2FB8B0FF, 0x0B7A78FF),
    ),
    (
        "host.blue",
        Fallback::ColorByAppearance(0x5B9DF5FF, 0x1F69D1FF),
    ),
    (
        "host.purple",
        Fallback::ColorByAppearance(0xA98BF5FF, 0x7A4FD6FF),
    ),
    (
        "host.pink",
        Fallback::ColorByAppearance(0xEE77B5FF, 0xC03584FF),
    ),
    ("shadow.modal.opacity", Fallback::SizeByAppearance(36., 14.)),
    ("shadow.modal.offset_y", Fallback::Size(8.)),
    ("shadow.modal.blur", Fallback::Size(24.)),
    ("shadow.float.opacity", Fallback::SizeByAppearance(22., 8.)),
    ("shadow.float.offset_y", Fallback::Size(2.)),
    ("shadow.float.blur", Fallback::Size(8.)),
    ("tabbar.height", Fallback::Size(34.)),
    ("statusbar.height", Fallback::Size(24.)),
    ("button.height", Fallback::Size(28.)),
    ("radius.button", Fallback::Token("radius.control")),
    ("opacity.disabled", Fallback::Size(50.)),
    ("sidebar.row.height", Fallback::Size(28.)),
    ("sidebar.row.height.compact", Fallback::Size(24.)),
];

/// The gpui-component colours a theme can set. Left unset, they keep the
/// library's own value, which it works out from its stock palette.
fn component_colors(t: &mut gpui_component::theme::ThemeColor) -> [(&'static str, &mut Hsla); 17] {
    [
        ("button.danger.background", &mut t.button_danger),
        ("button.danger.hover", &mut t.button_danger_hover),
        ("button.danger.active", &mut t.button_danger_active),
        ("button.danger.text", &mut t.button_danger_foreground),
        ("button.info.background", &mut t.button_info),
        ("button.info.hover", &mut t.button_info_hover),
        ("button.info.active", &mut t.button_info_active),
        ("button.info.text", &mut t.button_info_foreground),
        ("button.success.background", &mut t.button_success),
        ("button.success.hover", &mut t.button_success_hover),
        ("button.success.active", &mut t.button_success_active),
        ("button.success.text", &mut t.button_success_foreground),
        ("button.warning.background", &mut t.button_warning),
        ("button.warning.hover", &mut t.button_warning_hover),
        ("button.warning.active", &mut t.button_warning_active),
        ("button.warning.text", &mut t.button_warning_foreground),
        ("chart.grid", &mut t.chart_grid),
    ]
}

/// Font families a theme can set. The user's own font choice wins over both.
#[derive(Clone, Default)]
struct Fonts {
    ui_family: Option<String>,
    mono_family: Option<String>,
}

const FONT_TOKENS: &[&str] = &["ui.family", "mono.family"];

impl Fonts {
    fn get(&self, token: &str) -> Option<&Option<String>> {
        match token {
            "ui.family" => Some(&self.ui_family),
            "mono.family" => Some(&self.mono_family),
            _ => None,
        }
    }

    fn get_mut(&mut self, token: &str) -> Option<&mut Option<String>> {
        match token {
            "ui.family" => Some(&mut self.ui_family),
            "mono.family" => Some(&mut self.mono_family),
            _ => None,
        }
    }
}

/// Declares the sizes like `palette!` declares the colours.
macro_rules! sizes {
    ($($(#[$doc:meta])* $field:ident = $token:literal,)*) => {
        /// The sizes a theme file can set, in pixels at 100% interface scale.
        /// Opacities are in percent.
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        struct Sizes {
            $($(#[$doc])* $field: f32,)*
        }

        const SIZE_TOKENS: &[&str] = &[$($token),*];

        impl Sizes {
            fn get(&self, token: &str) -> Option<f32> {
                match token {
                    $($token => Some(self.$field),)*
                    _ => None,
                }
            }

            fn get_mut(&mut self, token: &str) -> Option<&mut f32> {
                match token {
                    $($token => Some(&mut self.$field),)*
                    _ => None,
                }
            }
        }
    };
}

sizes! {
    /// 0 hides every themed border.
    border_width = "border.width",
    /// Stock controls: buttons, inputs, dropdowns.
    radius_control = "radius.control",
    /// A host row in the list.
    row_height = "row.height",
    /// A row in the file panes.
    row_height_compact = "row.height.compact",
    /// The space between two rows, so their fills never touch.
    row_gap = "row.gap",
    radius_row = "radius.row",
    /// Until the user drags the sidebar's edge.
    sidebar_width = "sidebar.width",
    inspector_width = "inspector.width",
    /// The inspector's pane while it holds the host form.
    form_width = "form.width",
    radius_dialog = "radius.dialog",
    /// Menus, popovers and the command palette.
    radius_menu = "radius.menu",

    shadow_modal_opacity = "shadow.modal.opacity",
    shadow_modal_offset_y = "shadow.modal.offset_y",
    shadow_modal_blur = "shadow.modal.blur",
    shadow_float_opacity = "shadow.float.opacity",
    shadow_float_offset_y = "shadow.float.offset_y",
    shadow_float_blur = "shadow.float.blur",
    tabbar_height = "tabbar.height",
    statusbar_height = "statusbar.height",
    button_height = "button.height",
    radius_button = "radius.button",
    opacity_disabled = "opacity.disabled",
    sidebar_row_height = "sidebar.row.height",
    sidebar_row_height_compact = "sidebar.row.height.compact",
}

/// Theme colours made strong enough to see. Kept apart from the tokens, so an exported
/// theme has its own colours.
#[derive(Clone, Copy, Default)]
struct OnScreen {
    text_dim: Hsla,
    text_placeholder: Hsla,
    switch_on: Hsla,
}

const DIM_MIN_CONTRAST: f32 = 4.5;
const PLACEHOLDER_MIN_CONTRAST: f32 = 4.0;
const SWITCH_MIN_CONTRAST: f32 = 3.0;

impl OnScreen {
    fn new(p: &Palette) -> Self {
        let panes = p.solid_panes();
        let fields: Vec<Hsla> = panes
            .iter()
            .map(|pane| over(p.field_background, *pane))
            .collect();
        // Faint text is small, so it starts halfway to the next stronger colour.
        let dim = mix(p.text_dim, p.text_muted, 0.5);
        let placeholder = mix(p.text_placeholder, p.text_dim, 0.5);
        let accent = over(p.accent, p.modal_background);
        let thumb = over(p.switch_thumb, accent);
        Self {
            text_dim: strengthen(dim, p.text_muted, &panes, DIM_MIN_CONTRAST),
            text_placeholder: strengthen(
                placeholder,
                p.text_muted,
                &fields,
                PLACEHOLDER_MIN_CONTRAST,
            ),
            switch_on: strengthen(accent, opposite(thumb), &[thumb], SWITCH_MIN_CONTRAST),
        }
    }
}

/// `color` mixed toward `strong`, only as far as `minimum` on every ground needs.
fn strengthen(color: Hsla, strong: Hsla, grounds: &[Hsla], minimum: f32) -> Hsla {
    let is_enough = |color: &Hsla| {
        grounds
            .iter()
            .all(|ground| contrast(over(*color, *ground), *ground) >= minimum)
    };
    (0..20)
        .map(|step| mix(color, strong, step as f32 / 20.))
        .find(is_enough)
        .unwrap_or(strong)
}

/// Black or white, whichever stands out more on `ground`.
pub(crate) fn opposite(ground: Hsla) -> Hsla {
    // At this luminance the two have the same contrast.
    if luminance(ground) > 0.179 {
        gpui::black()
    } else {
        gpui::white()
    }
}

/// The master (0..=1) and each pane's own transparency (0..=1); `None` keeps the theme's alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Translucency {
    master: f32,
    sidebar: Option<f32>,
    content: Option<f32>,
    side_panel: Option<f32>,
    terminal: Option<f32>,
}

impl Translucency {
    const fn uniform(master: f32) -> Self {
        Self {
            master,
            sidebar: None,
            content: None,
            side_panel: None,
            terminal: None,
        }
    }
}

impl Palette {
    /// Final alpha = 1 - (1 - base) * master, where base is 1 - the pane's own transparency (or the theme's alpha).
    fn apply_translucency(&mut self, amount: Translucency) {
        self.theme_pane_alpha = [
            self.sidebar_background.a,
            self.list_background.a,
            self.inspector_background.a,
            self.terminal_pane_background.a,
        ];
        let max = f32::from(MAX_PANE_TRANSPARENCY) / 100.;
        for (pane, own) in [
            (&mut self.window_background, None),
            (&mut self.panel_background, None),
            (&mut self.surface, None),
            (&mut self.sidebar_background, amount.sidebar),
            (&mut self.list_background, amount.content),
            (&mut self.inspector_background, amount.side_panel),
            (&mut self.terminal_pane_background, amount.terminal),
        ] {
            let base = own.map_or(pane.a, |own| 1. - own.clamp(0., max));
            pane.a = pane_alpha(base, amount.master);
        }
    }

    /// The grounds of small text without translucency. A pane the theme leaves out has none.
    fn solid_panes(&self) -> Vec<Hsla> {
        [
            self.window_background,
            self.panel_background,
            self.surface,
            self.sidebar_background,
            self.list_background,
            self.inspector_background,
            self.modal_background,
        ]
        .into_iter()
        .filter(|pane| pane.a > 0.)
        .map(|pane| pane.alpha(1.))
        .collect()
    }

    fn hide_borders(&mut self) {
        for border in [
            &mut self.border,
            &mut self.border_focused,
            &mut self.border_float,
            &mut self.seam,
        ] {
            border.a = 0.;
        }
    }

    /// Fills every token that no file in the chain set.
    fn apply_fallbacks(&mut self, set: &[&str], is_light: bool) {
        for (token, fallback) in FALLBACKS {
            if set.contains(token) {
                continue;
            }
            match *fallback {
                Fallback::Token(source) => {
                    if let Some(color) = self.color(source) {
                        self.set_color(token, color);
                    } else if let Some(size) = self.sizes.get(source) {
                        self.set_size(token, size);
                    }
                }
                Fallback::Color(rgba) => self.set_color(token, gpui::rgba(rgba).into()),
                Fallback::ColorByAppearance(dark, light) => {
                    let rgba = if is_light { light } else { dark };
                    self.set_color(token, gpui::rgba(rgba).into())
                }
                Fallback::Size(size) => self.set_size(token, size),
                Fallback::SizeByAppearance(dark, light) => {
                    self.set_size(token, if is_light { light } else { dark })
                }
                Fallback::Component => self.component_unset.push(token),
            }
        }
    }

    fn set_color(&mut self, token: &str, color: Hsla) {
        if let Some(slot) = self.color_mut(token) {
            *slot = color;
        }
    }

    fn set_size(&mut self, token: &str, size: f32) {
        if let Some(slot) = self.sizes.get_mut(token) {
            *slot = size;
        }
    }

    /// In the order of the index a host stores.
    fn host_colors(&self) -> [Hsla; HOST_COLOR_COUNT] {
        [
            self.host_red,
            self.host_orange,
            self.host_yellow,
            self.host_green,
            self.host_teal,
            self.host_blue,
            self.host_purple,
            self.host_pink,
        ]
    }

    fn ansi(&self) -> [Hsla; 16] {
        [
            self.ansi_black,
            self.ansi_red,
            self.ansi_green,
            self.ansi_yellow,
            self.ansi_blue,
            self.ansi_magenta,
            self.ansi_cyan,
            self.ansi_white,
            self.ansi_bright_black,
            self.ansi_bright_red,
            self.ansi_bright_green,
            self.ansi_bright_yellow,
            self.ansi_bright_blue,
            self.ansi_bright_magenta,
            self.ansi_bright_cyan,
            self.ansi_bright_white,
        ]
    }
}

/// `alpha` at full translucency, 1 (solid) at none.
fn pane_alpha(alpha: f32, translucency: f32) -> f32 {
    alpha + (1. - alpha) * (1. - translucency.clamp(0., 1.))
}

/// macOS and Windows can blur what is behind the window; Linux stays opaque.
pub fn can_blur() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// The translucency preference as 0..=1; always 0 where the window cannot blur.
pub fn translucency(cx: &App) -> f32 {
    if !can_blur() {
        return 0.;
    }
    f32::from(Preferences::translucency(cx)) / 100.
}

fn translucency_amounts(cx: &App) -> Translucency {
    let panes = Preferences::pane_transparency(cx);
    let own = |amount: Option<u8>| amount.map(|percent| f32::from(percent) / 100.);
    Translucency {
        master: translucency(cx),
        sidebar: own(panes.sidebar),
        content: own(panes.content),
        side_panel: own(panes.side_panel),
        terminal: own(panes.terminal),
    }
}

/// What a pane's slider shows: its own value, else the one its theme gives.
pub fn pane_transparency(pane: Pane, cx: &App) -> u8 {
    if let Some(amount) = Preferences::pane_transparency(cx).get(pane) {
        return amount.min(MAX_PANE_TRANSPARENCY);
    }
    let index = match pane {
        Pane::Sidebar => 0,
        Pane::Content => 1,
        Pane::SidePanel => 2,
        Pane::Terminal => 3,
    };
    let percent = ((1. - active().theme_pane_alpha[index]) * 100.).round();
    percent.clamp(0., f32::from(MAX_PANE_TRANSPARENCY)) as u8
}

pub fn window_background(cx: &App) -> WindowBackgroundAppearance {
    if translucency(cx) > 0. {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// Turns the blur behind the window on or off, as the preferences say.
pub fn apply_window_background(window: &Window, cx: &App) {
    let background = window_background(cx);
    #[cfg(windows)]
    crate::native_window::set_background(window, background, is_light());
    #[cfg(not(windows))]
    window.set_background_appearance(background);
}

/// What the root paints under every screen where the window can blur: nothing
/// while it does, so the panes' own fills show, else the solid panel colour
/// that gpui-component's root paints elsewhere.
pub fn root_fill(cx: &App) -> Hsla {
    if !can_blur() || translucency(cx) > 0. {
        gpui::transparent_black()
    } else {
        active().panel_background
    }
}

static DARK: LazyLock<RwLock<Arc<Palette>>> =
    LazyLock::new(|| RwLock::new(Arc::new(files::default_palette(false))));
static LIGHT: LazyLock<RwLock<Arc<Palette>>> =
    LazyLock::new(|| RwLock::new(Arc::new(files::default_palette(true))));

/// A swap drops the old palette once the last reader lets go of it.
fn store_palettes(dark: Palette, light: Palette) {
    *DARK.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(dark);
    *LIGHT.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(light);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Re-resolves both palettes from the theme files and the preferences.
fn refresh_palettes(cx: &mut App) {
    let translucency = translucency_amounts(cx);
    let dark_id = Preferences::theme_id(false, cx);
    let light_id = Preferences::theme_id(true, cx);
    let library = cx.default_global::<ThemeLibrary>();
    let (dark, light) = library.select(&dark_id, &light_id, translucency);
    store_palettes(dark, light);
}

/// Loads every theme file and starts watching the themes folder. Runs once,
/// before the first window opens.
pub fn init(cx: &mut App) {
    apply_fonts(cx);
    cx.set_global(ThemeLibrary::load());
    files::watch_themes_folder(cx);
}

/// Re-reads the palettes and repaints in the current mode.
pub fn reapply(cx: &mut App) {
    refresh_palettes(cx);
    let mode = if is_light() {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    apply_mode(mode, None, cx);
    cx.refresh_windows();
}

/// Picks the theme used in dark (or light) mode and repaints.
pub fn set_theme_choice(is_light: bool, id: String, cx: &mut App) {
    Preferences::update(cx, |prefs| {
        if is_light {
            prefs.light_theme = id;
        } else {
            prefs.dark_theme = id;
        }
    });
    reapply(cx);
}

/// 0 turns the blur off and paints every pane solid.
pub fn set_translucency(amount: u8, window: &mut Window, cx: &mut App) {
    Preferences::update(cx, |prefs| prefs.translucency = amount.min(100));
    apply_window_background(window, cx);
    reapply(cx);
}

/// Pins one pane's transparency, in percent.
pub fn set_pane_transparency(pane: Pane, amount: u8, cx: &mut App) {
    Preferences::update(cx, |prefs| prefs.pane_transparency.set(pane, amount));
    reapply(cx);
}

/// Every pane follows its theme again.
pub fn reset_pane_transparency(cx: &mut App) {
    Preferences::update(cx, |prefs| prefs.pane_transparency = Default::default());
    reapply(cx);
}

static IS_LIGHT: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU32 = AtomicU32::new(0);
/// The auto interface scale of the display the window is on, as `f32` bits.
static AUTO_UI_SCALE: AtomicU32 = AtomicU32::new(0x3F80_0000);

/// The rem at 100%. Every `rems_from_px` value is relative to it.
pub const UI_REM_BASE: f32 = 14.;

/// No platform gives the panel size in mm, so this goes by logical width: a 27"
/// at 1440p is as dense as a laptop but sits farther away.
pub fn auto_ui_scale(display_width: f32) -> f32 {
    if display_width >= 2400. {
        1.2
    } else {
        1.0
    }
}

/// The window grows with the interface, but never past the free screen area:
/// a laptop at 150% has fewer points than the design size.
pub fn start_window_size(screen: Size<Pixels>, scale: f32) -> Size<Pixels> {
    size(
        px(1100. * scale).round().min(screen.width * 0.95),
        px(700. * scale).round().min(screen.height * 0.95),
    )
}

pub fn ui_scale(cx: &App) -> f32 {
    Preferences::ui_scale(cx).unwrap_or_else(auto_ui_scale_now)
}

pub fn auto_ui_scale_now() -> f32 {
    f32::from_bits(AUTO_UI_SCALE.load(Ordering::Relaxed))
}

/// Re-reads the window's display. Runs on open and on every move or resize.
pub fn sync_ui_scale(window: &Window, cx: &mut App) {
    let Some(display) = window.display(cx) else {
        return;
    };
    let auto = auto_ui_scale(display.bounds().size.width.into());
    if AUTO_UI_SCALE.swap(auto.to_bits(), Ordering::Relaxed) == auto.to_bits() {
        return;
    }
    apply_ui_scale(cx);
}

/// The fixed sizes the settings chips and the zoom shortcuts step through.
pub const UI_SCALE_STEPS: [f32; 5] = [0.9, 1.0, 1.1, 1.25, 1.5];

/// The next step up or down from `current`, which may sit between steps (auto).
fn next_ui_scale_step(current: f32, is_up: bool) -> f32 {
    let next = if is_up {
        UI_SCALE_STEPS.iter().find(|step| **step > current + 0.001)
    } else {
        UI_SCALE_STEPS
            .iter()
            .rev()
            .find(|step| **step < current - 0.001)
    };
    next.copied().unwrap_or(current)
}

pub fn step_ui_scale(is_up: bool, cx: &mut App) {
    let next = next_ui_scale_step(ui_scale(cx), is_up);
    set_ui_scale(Some(next), cx);
}

pub fn set_ui_scale(scale: Option<f32>, cx: &mut App) {
    Preferences::update(cx, |prefs| prefs.ui_scale = scale);
    apply_ui_scale(cx);
}

/// The window's rem: the font size times the interface scale.
fn base_rem(cx: &App) -> gpui::Pixels {
    px(Preferences::ui_font_size(cx) * ui_scale(cx))
}

/// How much larger than the design everything in `rems_from_px` is drawn: the
/// interface scale and the font size setting together.
pub fn rem_scale(cx: &App) -> f32 {
    base_rem(cx) / px(UI_REM_BASE)
}

/// Where a notification rests: the title row has buttons under it.
fn below_title_row(rem: Pixels) -> Pixels {
    crate::ui::window_chrome::TITLE_BAR_HEIGHT.to_pixels(rem) + px(6.)
}

/// And one at the bottom: over the status bar and the status message there.
fn above_status(rem: Pixels) -> Pixels {
    crate::ui::rems_from_px(56.).to_pixels(rem)
}

pub fn apply_ui_scale(cx: &mut App) {
    let rem = base_rem(cx);
    let theme = Theme::global_mut(cx);
    theme.font_size = rem;
    theme.notification.margins.top = below_title_row(rem);
    theme.notification.margins.bottom = above_status(rem);
    theme.font_family = ui_font();
    cx.refresh_windows();
}

/// A relaxed atomic load costs nothing on the render path, and unlike a
/// `thread_local!` it hands a background thread a complete palette rather than
/// a silently stale dark one.
fn active() -> Arc<Palette> {
    let slot = if IS_LIGHT.load(Ordering::Relaxed) {
        &LIGHT
    } else {
        &DARK
    };
    slot.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// What a small picture of the window in one theme needs, the panes solid.
pub struct ThemePreview {
    pub id: String,
    pub name: String,
    pub is_light: bool,
    pub sidebar: Hsla,
    pub list: Hsla,
    pub terminal: Hsla,
    pub seam: Hsla,
    pub border: Hsla,
    pub row_selected: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub dim: Hsla,
    pub accent: Hsla,
    pub success: Hsla,
    pub control: Hsla,
    pub primary: Hsla,
    pub primary_text: Hsla,
    pub terminal_text: Hsla,
    pub terminal_cursor: Hsla,
    pub red: Hsla,
    pub green: Hsla,
    pub yellow: Hsla,
    pub blue: Hsla,
    pub magenta: Hsla,
    pub radius_row: f32,
    pub radius_control: f32,
    pub radius_button: f32,
    pub border_width: f32,
}

impl ThemePreview {
    fn new(theme: &files::ThemeSource, palette: &Palette) -> Self {
        // Alpha 0 means the cursor takes the colour of the text.
        let terminal_cursor = if palette.terminal_cursor.a > 0. {
            palette.terminal_cursor
        } else {
            palette.terminal_foreground
        };
        Self {
            id: theme.id.clone(),
            name: theme.name.clone(),
            is_light: theme.is_light,
            sidebar: palette.sidebar_background,
            list: palette.list_background,
            terminal: palette.terminal_pane_background,
            seam: palette.seam,
            border: palette.border,
            row_selected: palette.row_selected,
            text: palette.text,
            muted: palette.text_muted,
            dim: palette.text_dim,
            accent: palette.accent,
            success: palette.success,
            control: palette.control_background,
            primary: palette.button_primary_background,
            primary_text: palette.button_primary_text,
            terminal_text: palette.terminal_foreground,
            terminal_cursor,
            red: palette.ansi_red,
            green: palette.ansi_green,
            yellow: palette.ansi_yellow,
            blue: palette.ansi_blue,
            magenta: palette.ansi_magenta,
            radius_row: palette.sizes.radius_row,
            radius_control: palette.sizes.radius_control,
            radius_button: palette.sizes.radius_button,
            border_width: palette.sizes.border_width,
        }
    }
}

pub fn is_light() -> bool {
    IS_LIGHT.load(Ordering::Relaxed)
}

/// Bumped on every real mode or palette change. The terminal bakes colours into its grid
/// cache, so it keys on this to know when to throw the cache away.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// Selects the palette the accessors read. A no-op call must not bump the
/// generation, or every open terminal would relayout for nothing.
fn set_mode(mode: ThemeMode) {
    let want_light = !mode.is_dark();
    if IS_LIGHT.swap(want_light, Ordering::Relaxed) == want_light {
        return;
    }
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// SF on macOS. Elsewhere the system face (Segoe UI on Windows) looks poor,
/// so the interface uses the bundled Inter.
pub const DEFAULT_UI_FONT: &str = if cfg!(target_os = "macos") {
    ".SystemUIFont"
} else {
    "Inter"
};
// Cascadia Code's Regular draws heavy next to the system font on macOS, so data text
// uses a static light instance of it (wght 320). Elsewhere text draws thinner and
// that instance is hard to read. The terminal keeps the real family.
pub const DEFAULT_MONO_FONT: &str = if cfg!(target_os = "macos") {
    "Flint Mono"
} else {
    "Cascadia Code"
};

static UI_FAMILY: RwLock<SharedString> = RwLock::new(SharedString::new_static(DEFAULT_UI_FONT));
static MONO_FAMILY: RwLock<SharedString> = RwLock::new(SharedString::new_static(DEFAULT_MONO_FONT));

/// The interface font.
pub fn ui_font() -> SharedString {
    UI_FAMILY
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The fonts for the letters that the interface font lacks. The system's own choice
/// draws Chinese forms in a Japanese text and the other way round.
/// shortcut: tooltips do not get these, they follow the languages of the computer.
pub fn font_fallbacks() -> Option<gpui::FontFallbacks> {
    let is_macos = cfg!(target_os = "macos");
    let family = match crate::i18n::code() {
        "ja" if is_macos => "Hiragino Sans",
        "ja" => "Yu Gothic UI",
        "zh-Hans" if is_macos => "PingFang SC",
        "zh-Hans" => "Microsoft YaHei UI",
        _ => return None,
    };
    Some(gpui::FontFallbacks::from_fonts(vec![family.into()]))
}

/// Font for everything that is data rather than interface: addresses,
/// paths, permissions. Kept apart from `ui_font` so data stays monospace
/// whatever the interface uses.
pub fn mono_font() -> SharedString {
    MONO_FAMILY
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The chosen family if this computer has it, else the default.
fn resolve_family(
    chosen: Option<&str>,
    installed: &[String],
    default: &'static str,
) -> SharedString {
    let Some(name) = chosen.filter(|name| *name != default) else {
        return default.into();
    };
    if installed.iter().any(|family| family == name) {
        return name.to_string().into();
    }
    tracing::warn!(
        font = name,
        "chosen font is not installed, using the default"
    );
    default.into()
}

/// Stores the families the accessors return: the user's font preference,
/// else the active theme's, else the default.
pub fn apply_fonts(cx: &mut App) {
    let theme = active();
    let (ui, mono) = cx
        .try_global::<Preferences>()
        .map(|prefs| (prefs.ui_font_family.clone(), prefs.mono_font_family.clone()))
        .unwrap_or_default();
    let ui = ui.or_else(|| theme.fonts.ui_family.clone());
    let mono = mono.or_else(|| theme.fonts.mono_family.clone());
    // Listing the installed fonts is slow, and a theme change lands here on every slider step.
    let is_unchanged = ui.as_deref().unwrap_or(DEFAULT_UI_FONT) == ui_font().as_ref()
        && mono.as_deref().unwrap_or(DEFAULT_MONO_FONT) == mono_font().as_ref();
    if is_unchanged {
        return;
    }
    let installed = cx.text_system().all_font_names();
    let ui = resolve_family(ui.as_deref(), &installed, DEFAULT_UI_FONT);
    let mono = resolve_family(mono.as_deref(), &installed, DEFAULT_MONO_FONT);
    *UI_FAMILY.write().unwrap_or_else(PoisonError::into_inner) = ui;
    *MONO_FAMILY.write().unwrap_or_else(PoisonError::into_inner) = mono;
}

pub fn text() -> Hsla {
    active().text
}

/// The window surface: title bar and sidebar.
pub fn chrome() -> Hsla {
    active().window_background
}

/// Borderless fill: inputs, quiet buttons, hovered rows on the chrome.
pub fn field() -> Hsla {
    active().field_background
}

/// A raised block inside a surface.
pub fn card() -> Hsla {
    active().card_background
}

/// A card as it looks on the page, for what has to hide something behind it.
pub fn solid_card() -> Hsla {
    over(card(), list_background().alpha(1.))
}

/// Opaque: the card's shadow would show through a clear fill.
pub fn card_selected() -> Hsla {
    mix(solid_card(), accent().alpha(1.), 0.09)
}

pub fn card_selected_hover() -> Hsla {
    mix(solid_card(), accent().alpha(1.), 0.13)
}

/// Where text is typed. On a light theme a grey field looks switched off.
pub fn input_fill() -> Hsla {
    if is_light() {
        solid_card()
    } else {
        field()
    }
}

pub fn card_fill() -> Background {
    lit_from_above(card())
}

pub fn card_fill_hover() -> Background {
    let toward = if is_light() { text() } else { gpui::white() };
    lit_from_above(mix(card(), toward, 0.04))
}

/// On a light theme the card's shadow does this job.
fn lit_from_above(fill: Hsla) -> Background {
    if is_light() {
        return fill.into();
    }
    linear_gradient(
        180.,
        linear_color_stop(mix(fill, gpui::white(), 0.035), 0.),
        linear_color_stop(fill, 1.),
    )
}

pub fn card_shadow() -> Vec<BoxShadow> {
    let (color, blur, inset) = match is_light() {
        // The shadow is also drawn under the card, so it would show through this one.
        true if card().a < 1. => return Vec::new(),
        true => (gpui::black().opacity(0.07), 3., false),
        false => (gpui::white().opacity(0.05), 0., true),
    };
    vec![BoxShadow {
        color,
        offset: point(px(0.), px(1.)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset,
    }]
}

/// A little accent at the top of a page, gone at the bottom of its element.
pub fn page_glow() -> Background {
    let strength = if is_light() { 0.05 } else { 0.07 };
    linear_gradient(
        180.,
        linear_color_stop(accent().opacity(strength), 0.),
        linear_color_stop(accent().opacity(0.), 1.),
    )
}

/// The tile of a host whose system is not known.
pub fn neutral_tile() -> Hsla {
    let amount = if is_light() { 0.55 } else { 0.3 };
    mix(list_background().alpha(1.), text().alpha(1.), amount)
}

/// Divider and panel outline.
pub fn border() -> Hsla {
    active().border
}

/// Placeholder text in inputs. No ThemeColor field exists for this.
pub fn text_placeholder() -> Hsla {
    active().on_screen.text_placeholder
}

/// Tertiary text: addresses, captions, column heads, icons.
pub fn text_dim() -> Hsla {
    active().on_screen.text_dim
}

/// The track of a switch that is on: the accent, or a darker one where the thumb would melt
/// into it.
pub fn switch_on() -> Hsla {
    active().on_screen.switch_on
}

/// The outline of a text field without focus. Not `border.focused`: in some
/// themes that is the accent, which marks the focused field.
pub fn field_border() -> Hsla {
    field_border_of(&active())
}

fn field_border_of(palette: &Palette) -> Hsla {
    palette.on_screen.text_dim.opacity(0.5)
}

/// `a` at 0, `b` at 1.
pub(crate) fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    let (a, b) = (gpui::Rgba::from(a), gpui::Rgba::from(b));
    let channel = |a: f32, b: f32| a + (b - a) * amount;
    gpui::Rgba {
        r: channel(a.r, b.r),
        g: channel(a.g, b.g),
        b: channel(a.b, b.b),
        a: channel(a.a, b.a),
    }
    .into()
}

/// Secondary muted text: pill labels, section heads.
pub fn muted_gray() -> Hsla {
    active().text_muted
}

/// Code and read-only field text.
pub fn text_editor() -> Hsla {
    active().text_editor
}

/// Popover surface: tasks popover, terminal suggestions, search bar.
pub fn pop_surface() -> Hsla {
    active().popover_background
}

pub fn float_border() -> Hsla {
    active().border_float
}

/// The settings modal's content pane.
pub fn modal_surface() -> Hsla {
    active().modal_background
}

/// Focused/variant border for popovers and context menus where the default
/// `border` is too faint to read.
pub fn border_focused() -> Hsla {
    active().border_focused
}

/// Status indicator "online" green. Also the colour of the check mark glyph.
pub fn status_online() -> Hsla {
    active().success
}

/// Accent base: the primary blue of progress bars and active runs.
pub fn accent() -> Hsla {
    active().accent
}

/// Text and icons drawn on the accent colour.
pub fn accent_ink() -> Hsla {
    active().accent_text
}

/// Accent soft tint: selected backgrounds.
pub fn accent_soft() -> Hsla {
    active().accent_soft
}

/// Accent pressed tint: pressed accent buttons.
pub fn accent_soft_press() -> Hsla {
    active().accent_soft_pressed
}

/// Tasks-popover error red: failed run glyph/bar.
pub fn run_red() -> Hsla {
    active().run_failed
}

/// Interactive element fill: pills, idle chips.
pub fn element() -> Hsla {
    active().control_background
}

pub fn element_hover() -> Hsla {
    active().control_hover
}

/// Pressed fill, one step past hover.
pub fn element_active() -> Hsla {
    active().control_active
}

/// Sync-conflict badge color. No ThemeColor field for this.
pub fn conflict() -> Hsla {
    active().status_conflict
}

/// Warning amber, for free helpers that have no `cx` to reach the theme.
pub fn warning() -> Hsla {
    active().warning
}

/// Window-control "close" accent, and the danger red.
pub fn red_error() -> Hsla {
    active().danger
}

/// Snippet glyph / "SCRIPT" pill teal.
pub fn cyan() -> Hsla {
    active().cyan
}

/// Terminal search hit. Yellow/amber, not the blue of `selection`, so a hit
/// inside a selection still stands out.
pub fn search_hit() -> Hsla {
    active().search_match
}

/// The search hit the user stepped to.
pub fn search_hit_active() -> Hsla {
    active().search_match_active
}

/// Recessed wash: inset detail panels, key chips.
pub fn sunken() -> Hsla {
    active().inset
}

/// Terminal default background: opaque, one step below `background`.
pub fn term_bg() -> Hsla {
    active().terminal_background
}

pub fn term_fg() -> Hsla {
    active().terminal_foreground
}

/// What the terminal pane is filled with: dense enough that the wallpaper
/// never shows through text.
pub fn terminal_pane_background() -> Hsla {
    active().terminal_pane_background
}

/// The 256 terminal colours of the theme: its 16 ANSI tokens, then the
/// standard xterm cube and grey ramp.
pub fn terminal_xterm() -> &'static [(u8, u8, u8); 256] {
    active().terminal_xterm
}

pub struct ShadowStyle {
    pub color: Hsla,
    pub offset_y: f32,
    pub blur: f32,
}

/// A dialog's shadow.
pub fn modal_shadow() -> ShadowStyle {
    let p = active();
    ShadowStyle {
        color: p.shadow_modal.opacity(p.sizes.shadow_modal_opacity / 100.),
        offset_y: p.sizes.shadow_modal_offset_y,
        blur: p.sizes.shadow_modal_blur,
    }
}

/// A menu's or popover's shadow.
pub fn float_shadow() -> ShadowStyle {
    let p = active();
    ShadowStyle {
        color: p.shadow_float.opacity(p.sizes.shadow_float_opacity / 100.),
        offset_y: p.sizes.shadow_float_offset_y,
        blur: p.sizes.shadow_float_blur,
    }
}

pub fn focus_ring() -> Hsla {
    active().focus_ring
}

pub fn titlebar_button_hover() -> Hsla {
    active().titlebar_button_hover
}

#[cfg(not(target_os = "macos"))]
pub fn window_control_hover() -> Hsla {
    active().window_control_hover
}

#[cfg(not(target_os = "macos"))]
pub fn window_close_background() -> Hsla {
    active().window_close_background
}

pub fn tabbar_background() -> Hsla {
    active().tabbar_background
}

/// A terminal tab's text, fill and hover fill, active or not.
pub fn tab_colors(is_active: bool) -> (Hsla, Hsla, Hsla) {
    let p = active();
    if is_active {
        (
            p.tab_active_text,
            p.tab_active_background,
            p.tab_active_hover,
        )
    } else {
        (p.tab_text, gpui::transparent_black(), p.tab_hover)
    }
}

pub fn statusbar_background() -> Hsla {
    active().statusbar_background
}

pub fn statusbar_border() -> Hsla {
    active().statusbar_border
}

/// `None` draws the cursor in the swapped colours of the cell under it.
/// The colour a host was given. `None` for an index of a newer build.
pub fn host_color(index: u8) -> Option<Hsla> {
    active().host_colors().get(usize::from(index)).copied()
}

pub fn terminal_cursor() -> Option<Hsla> {
    Some(active().terminal_cursor).filter(|color| color.a > 0.)
}

pub fn terminal_selection() -> Hsla {
    active().terminal_selection
}

/// The close glyph on the red hover of the Windows/Linux close button.
#[cfg(not(target_os = "macos"))]
pub fn window_close_text() -> Hsla {
    active().window_close_text
}

/// The hosts screen's three panes, most see-through first.
pub fn sidebar_background() -> Hsla {
    active().sidebar_background
}

pub fn list_background() -> Hsla {
    active().list_background
}

pub fn inspector_background() -> Hsla {
    active().inspector_background
}

/// The hairline where two panes meet.
pub fn seam() -> Hsla {
    active().seam
}

/// The fills of a list row: hovered, selected, and selected under the pointer.
pub fn row_hover() -> Hsla {
    active().row_hover
}

pub fn row_selected() -> Hsla {
    active().row_selected
}

pub fn row_selected_hover() -> Hsla {
    active().row_selected_hover
}

/// The sizes below are px at 100%.
pub fn border_width() -> f32 {
    active().sizes.border_width
}

pub fn row_height() -> f32 {
    active().sizes.row_height
}

pub fn row_height_compact() -> f32 {
    active().sizes.row_height_compact
}

pub fn row_gap() -> f32 {
    active().sizes.row_gap
}

pub fn row_radius() -> f32 {
    active().sizes.radius_row
}

pub fn default_sidebar_width() -> f32 {
    active().sizes.sidebar_width
}

pub fn inspector_width() -> f32 {
    active().sizes.inspector_width
}

pub fn form_width() -> f32 {
    active().sizes.form_width
}

pub fn control_radius() -> f32 {
    active().sizes.radius_control
}

pub fn dialog_radius() -> f32 {
    active().sizes.radius_dialog
}

/// Menus, popovers, tooltips and the command palette.
pub fn menu_radius() -> f32 {
    active().sizes.radius_menu
}

pub fn tabbar_height() -> f32 {
    active().sizes.tabbar_height
}

pub fn statusbar_height() -> f32 {
    active().sizes.statusbar_height
}

pub fn button_height() -> f32 {
    active().sizes.button_height
}

pub fn button_radius() -> f32 {
    active().sizes.radius_button
}

/// 0..=1.
pub fn disabled_opacity() -> f32 {
    active().sizes.opacity_disabled / 100.
}

pub fn sidebar_row_height(is_compact: bool) -> f32 {
    let sizes = active().sizes;
    if is_compact {
        sizes.sidebar_row_height_compact
    } else {
        sizes.sidebar_row_height
    }
}

/// Applies a theme preference: forces (or releases) the native window
/// appearance, resolves what "System" means right now, and repaints.
pub fn apply_preference(pref: ThemePreference, window: Option<&mut Window>, cx: &mut App) {
    // Order matters: `window_appearance()` reports the forced value while an
    // override is active, so System has to be resolved after the override is
    // cleared or it resolves to the mode we are leaving.
    cx.set_window_appearance(forced_appearance(pref));
    refresh_palettes(cx);
    let mode = resolve_mode(pref, cx.window_appearance());
    apply_mode(mode, window, cx);
}

/// `None` means "follow the OS". Forcing an appearance is what makes the native
/// window edge and traffic lights match a light app on a dark OS, but it also
/// stops the window tracking system changes, so System must not force one.
fn forced_appearance(pref: ThemePreference) -> Option<WindowAppearance> {
    match pref {
        ThemePreference::Dark => Some(WindowAppearance::Dark),
        ThemePreference::Light => Some(WindowAppearance::Light),
        ThemePreference::System => None,
    }
}

fn resolve_mode(pref: ThemePreference, system: WindowAppearance) -> ThemeMode {
    match pref {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::System => ThemeMode::from(system),
    }
}

/// Switches to `mode` and repaints. `Theme::change` must run even though we
/// overwrite every colour right after: gpui-component branches on the mode
/// internally (`Theme::input_background`, for one).
pub fn apply_mode(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    set_mode(mode);
    apply_fonts(cx);
    Theme::change(mode, window, cx);
    apply_theme(cx);
    crate::app_icon::apply(cx);
}

/// Paints our palette over gpui-component's stock theme.
///
/// Must run after every `Theme::change`: `apply_config` rewrites every colour
/// and every token from the registry config.
#[rustfmt::skip]
fn apply_theme(cx: &mut App) {
    let p = active();
    let rem = base_rem(cx);
    let t = Theme::global_mut(cx);

    t.font_family = ui_font();
    // gpui-component sizes every stock control off the theme's font size: it
    // is the window's rem, so `h_6`, `px_2`, `text_sm` and friends all scale
    // with it. 16px puts a plain Input at 32px and `text_sm` at 14px, both a
    // size up from the rest of the chrome; 14px lands them on the 22/28px
    // ladder the hand-built rows use.
    t.font_size = rem;
    t.notification.margins.top = below_title_row(rem);
    t.notification.margins.bottom = above_status(rem);
    t.radius = px(p.sizes.radius_control) * (rem / px(UI_REM_BASE));

    t.background       = p.panel_background;
    t.foreground       = p.text;
    t.muted            = p.surface;
    // The library draws placeholders with it; our own muted text is `muted_gray`.
    t.muted_foreground = p.on_screen.text_placeholder;

    t.border = p.border;
    t.input  = field_border();
    t.ring   = p.focus_ring;

    t.primary            = p.accent;
    t.primary_hover      = p.accent_hover;
    t.primary_active     = p.accent_active;
    t.primary_foreground = p.accent_text;

    t.button_primary            = p.button_primary_background;
    t.button_primary_hover      = p.button_primary_hover;
    t.button_primary_active     = p.button_primary_active;
    t.button_primary_foreground = p.button_primary_text;

    // Unset, these fall back to a stock grey that looks muddy on our background.
    t.button_foreground           = p.text;
    t.button_secondary            = p.control_background;
    t.button_secondary_hover      = p.control_hover;
    t.button_secondary_active     = p.control_active;
    t.button_secondary_foreground = p.text;

    t.secondary            = p.surface;
    t.secondary_hover      = p.control_hover;
    t.secondary_active     = p.control_active;
    t.secondary_foreground = p.text;

    // gpui-component's "accent" is its hover fill, not our accent blue. Ghost
    // buttons show it at half strength, so a plain surface colour vanished on dialogs.
    t.accent            = p.control_hover;
    t.accent_foreground = p.text;

    t.popover            = p.popover_background;
    t.popover_foreground = p.text;

    t.tab_bar               = p.surface;
    t.tab_bar_segmented     = p.control_background;
    t.tab                   = p.surface;
    t.tab_active            = p.panel_background; // active tab "down" onto the ground
    t.tab_active_foreground = p.text;
    t.tab_foreground        = p.text_muted;

    t.title_bar        = p.window_background;
    t.title_bar_border = p.border;

    // `Theme.list` is `ListSettings`, so the colour only reaches the theme
    // through `t.colors.list`.
    t.colors.list        = gpui::rgba(0x00000000).into(); // transparent, inherits parent bg
    t.list_head          = p.surface_sunken;
    t.list_hover         = p.control_hover;
    t.list_active        = p.control_active;
    t.list_active_border = p.accent;
    t.list_even          = gpui::rgba(0x00000000).into(); // transparent, no stripes

    t.danger            = p.danger;
    t.danger_hover      = p.danger_hover;
    t.danger_active     = p.danger_active;
    t.danger_foreground = p.danger_text;

    t.success            = p.success;
    t.success_hover      = p.success_hover;
    t.success_active     = p.success_active;
    t.success_foreground = p.success_text;

    t.warning            = p.warning;
    t.warning_hover      = p.warning_hover;
    t.warning_active     = p.warning_active;
    t.warning_foreground = p.warning_text;

    // No info colour of its own: info is the accent.
    t.info            = p.accent;
    t.info_hover      = p.accent_hover;
    t.info_active     = p.accent_active;
    t.info_foreground = p.accent_text;

    t.selection   = p.selection;
    t.drop_target = p.drop_target;

    t.scrollbar             = p.scrollbar_track;
    t.scrollbar_thumb       = p.scrollbar_thumb;
    t.scrollbar_thumb_hover = p.scrollbar_thumb_hover;

    t.overlay = p.modal_overlay;

    t.sidebar                    = p.window_background;
    t.sidebar_accent             = p.control_hover;
    t.sidebar_accent_foreground  = p.text;
    t.sidebar_border             = p.border;
    t.sidebar_foreground         = p.text;
    t.sidebar_primary            = p.accent;
    t.sidebar_primary_foreground = p.accent_text;

    t.accordion = p.surface;

    t.group_box            = p.surface;
    t.group_box_foreground = p.text;

    t.caret = p.accent;

    t.link        = p.accent;
    t.link_hover  = p.accent_hover;
    t.link_active = p.accent_active;

    t.progress_bar = p.accent;
    t.slider_bar   = p.control_background;
    t.slider_thumb = p.accent;
    t.switch       = p.switch_off;
    t.switch_thumb = p.switch_thumb;

    t.skeleton = p.control_background;

    t.drag_border = p.accent;

    t.description_list_label            = p.surface;
    t.description_list_label_foreground = p.text_muted;

    t.table                 = gpui::rgba(0x00000000).into(); // transparent
    t.table_active          = p.control_active;
    t.table_active_border   = p.accent;
    t.table_even            = p.surface; // subtle stripe
    t.table_head            = p.surface_sunken;
    t.table_head_foreground = p.text_muted;
    t.table_foot            = p.surface_sunken;
    t.table_foot_foreground = p.text_muted;
    t.table_hover           = p.control_hover;
    t.table_row_border      = p.border;

    // Linux only.
    t.window_border = p.border;

    t.chart_1       = p.accent;
    t.chart_2       = p.success;
    t.chart_3       = p.warning;
    t.chart_4       = p.magenta;
    t.chart_5       = p.cyan;
    t.chart_bullish = p.success;
    t.chart_bearish = p.danger;

    t.red           = p.danger;
    t.red_light     = p.run_failed;
    t.green         = p.success;
    t.green_light   = p.green_light;
    t.blue          = p.accent;
    t.blue_light    = p.blue_light;
    t.yellow        = p.yellow;
    t.yellow_light  = p.yellow_light;
    t.magenta       = p.magenta;
    t.magenta_light = p.magenta_light;
    t.cyan          = p.cyan;
    t.cyan_light    = p.cyan_light;

    t.status_bar        = p.statusbar_background;
    t.status_bar_border = p.statusbar_border;

    for (token, slot) in component_colors(&mut t.colors) {
        if let Some(color) = p.color(token).filter(|_| !p.component_unset.contains(&token)) {
            *slot = color;
        }
    }

    // Tooltip, Checkbox, Switch, Kbd, Notification, GroupBox and Root all read
    // `tokens`, never `colors`. Without this they keep gpui-component's stock
    // values and stay dark in light mode.
    t.tokens = ThemeTokens::from(&t.colors);

    match serde_json::from_value(syntax_style(&p)) {
        Ok(style) => t.highlight_theme = Arc::new(HighlightTheme {
            name: "flint".into(),
            appearance: t.mode,
            style,
        }),
        Err(e) => tracing::error!(?e, "syntax colours were not applied"),
    }
}

/// The contrast below which a syntax colour gives way to the plain text colour.
const SYNTAX_MIN_CONTRAST: f32 = 4.0;

/// The file editor's colours, all from tokens of the theme: gpui-component's
/// own ones only know light and dark, not the theme's ground.
fn syntax_style(p: &Palette) -> serde_json::Value {
    // gpui-component drops the alpha of a syntax colour, so it gets a solid one.
    let color = |token: Hsla| {
        let seen = over(token, p.modal_background);
        let is_readable = contrast(seen, p.modal_background) >= SYNTAX_MIN_CONTRAST;
        serde_json::json!(if is_readable {
            seen
        } else {
            over(p.text_editor, p.modal_background)
        })
    };
    let mut syntax = serde_json::Map::new();
    for (names, token) in [
        (&["comment", "comment.doc"][..], p.text_muted),
        (&["keyword", "boolean", "tag.doctype", "preproc"], p.magenta),
        (&["string", "text.literal", "text.code.span"], p.success),
        (
            &["number", "constant", "title", "variable.special"],
            p.warning,
        ),
        (
            &[
                "function",
                "property",
                "attribute",
                "tag",
                "link_text",
                "link_uri",
                "label",
            ],
            p.accent,
        ),
        (&["type", "constructor", "enum", "variant"], p.cyan),
    ] {
        for name in names {
            syntax.insert(
                name.to_string(),
                serde_json::json!({ "color": color(token) }),
            );
        }
    }
    syntax.insert(
        "emphasis".into(),
        serde_json::json!({ "font_style": "italic" }),
    );
    syntax.insert(
        "emphasis.strong".into(),
        serde_json::json!({ "font_weight": 700 }),
    );
    serde_json::json!({
        // The panel behind the editor shows through.
        "editor.background": gpui::transparent_black(),
        // Without its own colour the line numbers get a black strip.
        "editor.gutter.background": p.modal_background,
        "editor.foreground": p.text_editor,
        "editor.active_line.background": p.row_hover,
        "editor.line_number": p.text_dim,
        "editor.active_line_number": p.text_muted,
        "editor.invisible": p.text_dim,
        "syntax": syntax,
    })
}

/// WCAG 2.1 relative luminance.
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

/// The solid colour seen where `top` lies on `bottom`.
fn over(top: Hsla, bottom: Hsla) -> Hsla {
    let (top, bottom) = (gpui::Rgba::from(top), gpui::Rgba::from(bottom));
    let mix = |t: f32, b: f32| top.a * t + (1. - top.a) * b;
    gpui::Rgba {
        r: mix(top.r, bottom.r),
        g: mix(top.g, bottom.g),
        b: mix(top.b, bottom.b),
        a: 1.,
    }
    .into()
}

/// WCAG contrast ratio between two opaque colours.
pub(crate) fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_font_falls_back_to_the_default() {
        let installed = vec!["Inter".to_string()];
        assert_eq!(resolve_family(None, &installed, "Default"), "Default");
        assert_eq!(
            resolve_family(Some("Inter"), &installed, "Default"),
            "Inter"
        );
        assert_eq!(
            resolve_family(Some("Gone"), &installed, "Default"),
            "Default"
        );
    }

    #[test]
    fn auto_ui_scale_grows_only_on_wide_displays() {
        assert_eq!(auto_ui_scale(1470.), 1.0);
        assert_eq!(auto_ui_scale(1920.), 1.0);
        assert_eq!(auto_ui_scale(2560.), 1.2);
    }

    #[test]
    fn the_start_window_fits_the_screen() {
        let start =
            |width, height| start_window_size(size(px(width), px(height)), auto_ui_scale(width));
        assert_eq!(start(1512., 900.), size(px(1100.), px(700.)));
        assert_eq!(start(2560., 1392.), size(px(1320.), px(840.)));
        // 1920x1080 at 150% and 175%, less the taskbar.
        for (width, height) in [(1280., 672.), (1097., 569.)] {
            let fitted = start(width, height);
            assert!(fitted.width < px(width) && fitted.height < px(height));
        }
    }

    #[test]
    fn ui_scale_steps_stop_at_the_ends() {
        assert_eq!(next_ui_scale_step(1.0, true), 1.1);
        assert_eq!(next_ui_scale_step(1.2, true), 1.25);
        assert_eq!(next_ui_scale_step(1.2, false), 1.1);
        assert_eq!(next_ui_scale_step(1.5, true), 1.5);
        assert_eq!(next_ui_scale_step(0.9, false), 0.9);
    }

    /// Grounds and roles carry alpha, so both are flattened over the opaque
    /// list fill first. A theme may set tertiary text near 3:1; it is drawn stronger.
    fn assert_roles_readable(base: Hsla, grounds: &[(&str, Hsla)], roles: &[(&str, Hsla)]) {
        for (role_name, role) in roles {
            let minimum = match *role_name {
                "text_dim" => 3.0,
                "text_dim on screen" => 3.75,
                _ => 4.5,
            };
            for (ground_name, ground) in grounds {
                let ground = over(*ground, base);
                let ratio = contrast(over(*role, ground), ground);
                assert!(
                    ratio >= minimum,
                    "{role_name} on {ground_name} is {ratio:.2}:1, below {minimum}"
                );
            }
        }
    }

    /// The palette selector is process-wide and `cargo test` runs test functions
    /// in parallel, so every assertion that flips it lives in this one test and
    /// it restores Dark before returning.
    fn stored(slot: &RwLock<Arc<Palette>>) -> Arc<Palette> {
        slot.read().unwrap().clone()
    }

    #[test]
    fn palette_switches_and_restores() {
        assert_eq!(text(), stored(&DARK).text);
        assert_eq!(accent(), stored(&DARK).accent);

        let before = generation();
        set_mode(ThemeMode::Light);
        assert_eq!(text(), stored(&LIGHT).text);
        assert_eq!(accent(), stored(&LIGHT).accent);
        assert!(is_light());
        assert!(generation() > before);

        // Re-selecting the active mode must not invalidate the terminal caches.
        let steady = generation();
        set_mode(ThemeMode::Light);
        assert_eq!(generation(), steady);

        set_mode(ThemeMode::Dark);
        assert!(!is_light());
        assert_eq!(text(), stored(&DARK).text);
        assert_eq!(accent(), stored(&DARK).accent);
    }

    /// Every light role the app paints as text or as a legible glyph, against
    /// every ground it can land on. `element_hover` and `element_active` are in
    /// here because a hovered or selected row is a background like any other:
    /// `list_hover` and `list_active` are exactly those two.
    #[test]
    fn light_text_roles_meet_wcag_aa() {
        for id in [
            DEFAULT_LIGHT,
            "paper",
            "catppuccin-latte",
            "solarized-light",
            "github-light",
            "one-light",
        ] {
            assert_light_roles_readable(&files::builtin_palette(id));
        }
    }

    #[test]
    fn syntax_colours_are_readable_in_every_theme() {
        use gpui_component::highlighter::{HighlightThemeStyle, SyntaxColors};
        let names = [
            "comment",
            "keyword",
            "boolean",
            "string",
            "number",
            "constant",
            "title",
            "function",
            "property",
            "attribute",
            "tag",
            "type",
            "constructor",
        ];
        for id in files::builtin_ids() {
            let palette = files::builtin_palette(id);
            let style: HighlightThemeStyle =
                serde_json::from_value(syntax_style(&palette)).unwrap();
            let syntax: &SyntaxColors = &style.syntax;
            for name in names {
                let color = syntax.style(name).and_then(|s| s.color).unwrap();
                let ratio = contrast(color, palette.modal_background);
                assert!(
                    ratio >= SYNTAX_MIN_CONTRAST,
                    "{name} in {id} is {ratio:.2}:1"
                );
            }
        }
        // Too pale on its light ground, so plain text takes its place.
        let latte = files::builtin_palette("catppuccin-latte");
        let style: HighlightThemeStyle = serde_json::from_value(syntax_style(&latte)).unwrap();
        let keyword = style.syntax.style("keyword").and_then(|s| s.color).unwrap();
        assert!((luminance(keyword) - luminance(latte.text_editor)).abs() < 0.001);
    }

    fn assert_light_roles_readable(p: &Palette) {
        let grounds = [
            ("background", p.panel_background),
            ("card", p.card_background),
            ("surface", p.surface),
            ("sidebar", p.sidebar_background),
            ("list", p.list_background),
            ("inspector", p.inspector_background),
            (
                "row_selected",
                over(p.row_selected, over(p.list_background, p.modal_background)),
            ),
            (
                "row_selected_hover",
                over(
                    p.row_selected_hover,
                    over(p.list_background, p.modal_background),
                ),
            ),
            ("surface_sunken", p.surface_sunken),
            ("element", p.control_background),
            ("element_hover", p.control_hover),
            ("element_active", p.control_active),
            ("drop_target", p.drop_target),
        ];
        let roles = [
            ("text", p.text),
            ("text_muted", p.text_muted),
            ("text_dim", p.text_dim),
            ("text_dim on screen", p.on_screen.text_dim),
            ("text_editor", p.text_editor),
            ("accent", p.accent),
            ("success", p.success),
            ("warning", p.warning),
            ("danger", p.danger),
            ("run_red", p.run_failed),
            ("green_vc", p.green_light),
            ("conflict", p.status_conflict),
            ("yellow", p.yellow),
            ("cyan", p.cyan),
        ];
        assert_roles_readable(p.modal_background, &grounds, &roles);
    }

    #[test]
    fn dark_text_roles_meet_wcag_aa() {
        for id in [
            DEFAULT_DARK,
            "graphite",
            "midnight",
            "phosphor",
            "synthwave",
            "compact-slate",
            "high-contrast",
            "dracula",
            "one-dark",
            "tokyo-night",
            "catppuccin-mocha",
            "nord",
            "gruvbox-dark",
            "solarized-dark",
            "monokai",
            "github-dark",
            "night-owl",
            "ayu-dark",
            "rose-pine",
            "kanagawa",
        ] {
            assert_dark_roles_readable(&files::builtin_palette(id));
        }
    }

    fn assert_dark_roles_readable(p: &Palette) {
        let grounds = [
            ("chrome", p.window_background),
            ("background", p.panel_background),
            ("card", p.card_background),
            ("surface", p.surface),
            ("sidebar", p.sidebar_background),
            ("list", p.list_background),
            ("inspector", p.inspector_background),
            (
                "row_selected",
                over(p.row_selected, over(p.list_background, p.modal_background)),
            ),
            (
                "row_selected_hover",
                over(
                    p.row_selected_hover,
                    over(p.list_background, p.modal_background),
                ),
            ),
        ];
        let roles = [
            ("text", p.text),
            ("text_muted", p.text_muted),
            ("text_dim", p.text_dim),
            ("text_dim on screen", p.on_screen.text_dim),
        ];
        assert_roles_readable(p.modal_background, &grounds, &roles);
    }

    /// Ink is painted on its own filled surface, so it is measured against that.
    #[test]
    fn light_ink_meets_wcag_aa() {
        for id in [
            DEFAULT_LIGHT,
            "paper",
            "catppuccin-latte",
            "solarized-light",
            "github-light",
            "one-light",
        ] {
            assert_light_ink_readable(&files::builtin_palette(id));
        }
    }

    fn assert_light_ink_readable(p: &Palette) {
        for (name, ink, fill) in [
            ("accent_ink", p.accent_text, p.accent),
            ("danger_ink", p.danger_text, p.danger),
            ("success_ink", p.success_text, p.success),
            ("warning_ink", p.warning_text, p.warning),
        ] {
            let ratio = contrast(ink, fill);
            assert!(ratio >= 4.5, "{name} is {ratio:.2}:1 on its fill, below AA");
        }
    }

    #[test]
    fn faint_text_is_readable_in_every_theme_and_keeps_its_rank() {
        for id in files::builtin_ids() {
            let p = files::builtin_palette(id);
            let ratio = |color: Hsla, ground: Hsla| contrast(over(color, ground), ground);
            for pane in p.solid_panes() {
                let dim = ratio(p.on_screen.text_dim, pane);
                assert!(dim >= 4.5, "{id}: dim is {dim:.2}");
                let muted = ratio(p.text_muted, pane);
                assert!(muted > dim * 1.03, "{id}: muted {muted:.2}, dim {dim:.2}");

                let field = over(p.field_background, pane);
                let placeholder = ratio(p.on_screen.text_placeholder, field);
                assert!(placeholder >= 4., "{id}: placeholder is {placeholder:.2}");
                let typed = ratio(p.text, field);
                assert!(
                    typed > placeholder * 1.15,
                    "{id}: typed {typed:.2}, placeholder {placeholder:.2}"
                );
            }
            // Menus and the rail of Settings: less room there, but never faint.
            for ground in [p.popover_background, p.modal_rail] {
                let dim = ratio(p.on_screen.text_dim, ground.alpha(1.));
                assert!(dim >= 3.9, "{id}: dim is {dim:.2} on a menu or the rail");
            }
        }
    }

    #[test]
    fn a_switch_shows_its_thumb_and_its_state_in_every_theme() {
        for id in files::builtin_ids() {
            let p = files::builtin_palette(id);
            let page = p.modal_background;
            let (on, off) = (p.on_screen.switch_on, over(p.switch_off, page));
            let thumb = contrast(over(p.switch_thumb, on), on);
            assert!(thumb >= 3., "{id}: the thumb is {thumb:.2} on the track");
            assert!(contrast(on, page) >= 3., "{id}: the track on the page");
            assert!(contrast(on, off) >= 2., "{id}: on next to off");
            if contrast(over(p.switch_thumb, p.accent), p.accent) >= 3. {
                assert!(contrast(on, p.accent) < 1.01, "{id} keeps its accent");
            }
        }
    }

    #[test]
    fn on_screen_colours_work_for_an_unknown_theme() {
        let mut p = files::builtin_palette(DEFAULT_DARK);
        p.surface = gpui::transparent_black();
        for (thumb, accent) in [(0.5, 0.5), (0., 0.1), (1., 1.), (0.2, 0.3)] {
            p.switch_thumb = gpui::hsla(0., 0., thumb, 1.);
            p.accent = gpui::hsla(0., 0., accent, 1.);
            let on = OnScreen::new(&p).switch_on;
            assert!(contrast(p.switch_thumb, on) >= 3., "{thumb} on {accent}");
        }
        // Dim text never gets stronger than the theme's own secondary text.
        p.text_muted = p.modal_background;
        assert_eq!(OnScreen::new(&p).text_dim, p.text_muted);
    }

    #[test]
    fn terminal_grey_is_readable_and_dimmer_than_text_in_every_theme() {
        for id in files::builtin_ids() {
            let p = files::builtin_palette(id);
            for ground in [p.terminal_background, p.terminal_pane_background.alpha(1.)] {
                let grey = contrast(p.ansi_bright_black, ground);
                assert!(grey >= 3., "{id}: {grey:.2}");
                assert!(grey < contrast(p.terminal_foreground, ground), "{id}");
            }
        }
    }

    #[test]
    fn a_field_without_focus_has_a_visible_outline() {
        for id in [
            DEFAULT_DARK,
            DEFAULT_LIGHT,
            "paper",
            "solarized-light",
            "phosphor",
            "high-contrast",
        ] {
            let mut palette = files::builtin_palette(id);
            palette.apply_translucency(Translucency::uniform(0.));
            for ground in [palette.sidebar_background, palette.list_background] {
                let ratio = contrast(over(field_border_of(&palette), ground), ground);
                assert!(ratio >= 1.8, "{id}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn host_colors_stand_out_in_every_built_in_theme() {
        for id in files::builtin_ids() {
            let mut palette = files::builtin_palette(id);
            palette.apply_translucency(Translucency::uniform(0.));
            for ground in [
                palette.sidebar_background,
                palette.list_background,
                palette.inspector_background,
                palette.terminal_pane_background,
            ] {
                for (index, color) in palette.host_colors().into_iter().enumerate() {
                    let ratio = contrast(over(color, ground), ground);
                    assert!(ratio >= 3., "{id}: colour {index} is {ratio:.2}:1");
                }
            }
        }
    }

    #[test]
    fn an_unknown_host_color_is_no_color() {
        assert!(host_color(0).is_some());
        assert_eq!(host_color(HOST_COLOR_COUNT as u8), None);
        assert_eq!(host_color(u8::MAX), None);
    }

    #[test]
    fn translucency_moves_pane_alpha_toward_opaque() {
        assert_eq!(pane_alpha(0.78, 1.), 0.78);
        assert_eq!(pane_alpha(0.78, 0.), 1.);
        assert!((pane_alpha(0.6, 0.5) - 0.8).abs() < 1e-6);

        let theme = files::builtin_palette(DEFAULT_DARK);
        let mut solid = theme.clone();
        solid.apply_translucency(Translucency::uniform(0.));
        assert_eq!(solid.window_background.a, 1.);
        assert_eq!(solid.panel_background.a, 1.);
        assert_eq!(solid.surface.a, 1.);
        let mut full = theme.clone();
        full.apply_translucency(Translucency::uniform(1.));
        assert_eq!(full.window_background.a, theme.window_background.a);
        assert!(theme.window_background.a < 1.);
    }

    fn panes_after(amount: Translucency) -> [f32; 4] {
        let mut palette = files::builtin_palette(DEFAULT_DARK);
        palette.apply_translucency(amount);
        [
            palette.sidebar_background.a,
            palette.list_background.a,
            palette.inspector_background.a,
            palette.terminal_pane_background.a,
        ]
    }

    fn all_panes(own: Option<f32>, master: f32) -> Translucency {
        Translucency {
            master,
            sidebar: own,
            content: own,
            side_panel: own,
            terminal: own,
        }
    }

    #[test]
    fn unset_panes_keep_the_theme_alpha_exactly() {
        let mut palette = files::builtin_palette(DEFAULT_DARK);
        palette.apply_translucency(Translucency::uniform(1.));
        assert_eq!(
            panes_after(Translucency::uniform(1.)),
            palette.theme_pane_alpha
        );
        assert!(palette.theme_pane_alpha[0] < 1.);
    }

    #[test]
    fn equal_explicit_values_give_equal_alpha() {
        let alphas = panes_after(all_panes(Some(0.3), 1.));
        assert!(alphas.iter().all(|alpha| (alpha - 0.7).abs() < 1e-6));
        assert_eq!(alphas[0], alphas[3]);
        assert_eq!(panes_after(all_panes(Some(0.), 1.)), [1.; 4]);
        assert!(panes_after(all_panes(Some(0.6), 1.))
            .iter()
            .all(|a| (a - 0.4).abs() < 1e-6));
    }

    #[test]
    fn master_scales_the_transparency_and_zero_is_solid() {
        let half = panes_after(all_panes(Some(0.4), 0.5));
        assert!(half.iter().all(|alpha| (alpha - 0.8).abs() < 1e-6));
        assert_eq!(panes_after(all_panes(Some(0.4), 0.)), [1.; 4]);
        assert_eq!(panes_after(all_panes(None, 0.)), [1.; 4]);
        let one_explicit = Translucency {
            sidebar: Some(0.),
            ..Translucency::uniform(1.)
        };
        let after = panes_after(one_explicit);
        assert_eq!(after[0], 1.);
        assert_eq!(after[1..], panes_after(Translucency::uniform(1.))[1..]);
    }

    #[test]
    fn pane_alpha_is_monotonic_in_both_amounts() {
        let steps = [0., 0.25, 0.5, 0.75, 1.];
        for master in steps {
            for pair in steps.windows(2) {
                let less = pane_alpha(0.6, master * pair[0]);
                let more = pane_alpha(0.6, master * pair[1]);
                assert!(more <= less, "more see-through must never be more opaque");
                let less = pane_alpha(0.6, pair[0] * master);
                let more = pane_alpha(0.6, pair[1] * master);
                assert!(more <= less);
            }
        }
        assert_eq!(pane_alpha(0.6, 1. * 1.), 0.6);
    }

    #[test]
    fn resolve_mode_covers_every_combination() {
        use WindowAppearance::*;
        for system in [Light, VibrantLight, Dark, VibrantDark] {
            assert_eq!(resolve_mode(ThemePreference::Dark, system), ThemeMode::Dark);
            assert_eq!(
                resolve_mode(ThemePreference::Light, system),
                ThemeMode::Light
            );
        }
        assert_eq!(
            resolve_mode(ThemePreference::System, WindowAppearance::Light),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_mode(ThemePreference::System, WindowAppearance::VibrantLight),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_mode(ThemePreference::System, WindowAppearance::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_mode(ThemePreference::System, WindowAppearance::VibrantDark),
            ThemeMode::Dark
        );
    }

    #[test]
    fn forced_appearance_only_releases_for_system() {
        assert_eq!(
            forced_appearance(ThemePreference::Dark),
            Some(WindowAppearance::Dark)
        );
        assert_eq!(
            forced_appearance(ThemePreference::Light),
            Some(WindowAppearance::Light)
        );
        assert_eq!(forced_appearance(ThemePreference::System), None);
    }
}
