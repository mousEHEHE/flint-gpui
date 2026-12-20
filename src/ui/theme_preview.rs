//! A small picture of the app window in a given theme, drawn from blocks in
//! that theme's own colours, and the cards to pick a theme by it.

use gpui::prelude::*;
use gpui::{div, App, Div, ElementId, Hsla, Rems, SharedString, Stateful, Window};
use gpui_component::{h_flex, v_flex};

use crate::theme::ThemePreview;
use crate::ui::rems_from_px;

/// The sizes below are drawn for this width; `Pen` scales them to the real one.
const DRAWN_WIDTH: f32 = 190.;
const HEIGHT_RATIO: f32 = 0.625;
/// Theme radii are for real controls, about this much larger than the drawn ones.
const RADIUS_SCALE: f32 = 0.4;
/// Three cards fit a settings page.
const CARD_PICTURE_WIDTH: f32 = 182.;
/// The picture, then the paddings and borders on both sides.
const CARD_WIDTH: f32 = CARD_PICTURE_WIDTH + 2. * (2. + 1.5 + 1. + 1.);
const CARD_GAP: f32 = 12.;

/// A theme and the scale its picture is drawn at.
struct Pen<'a> {
    theme: &'a ThemePreview,
    scale: f32,
}

impl Pen<'_> {
    fn size(&self, value: f32) -> Rems {
        rems_from_px(value * self.scale)
    }

    fn radius(&self, theme_radius: f32) -> Rems {
        self.size(theme_radius * RADIUS_SCALE)
    }

    /// Stands for a piece of text.
    fn bar(&self, width: f32, color: Hsla) -> Div {
        div()
            .flex_none()
            .w(self.size(width))
            .h(self.size(3.))
            .rounded(self.radius(self.theme.radius_control.min(3.)))
            .bg(color)
    }

    fn dot(&self, size: f32, color: Hsla) -> Div {
        div()
            .flex_none()
            .size(self.size(size))
            .rounded_full()
            .bg(color)
    }

    fn icon(&self, color: Hsla) -> Div {
        div()
            .flex_none()
            .size(self.size(6.))
            .rounded(self.radius(self.theme.radius_control))
            .bg(color)
    }

    fn sidebar(&self) -> Div {
        let theme = self.theme;
        let row = |icon: Hsla, width: f32, color: Hsla| {
            h_flex()
                .h(self.size(11.))
                .px(self.size(4.))
                .gap(self.size(4.))
                .items_center()
                .rounded(self.radius(theme.radius_row))
                .child(self.icon(icon))
                .child(self.bar(width, color))
        };
        v_flex()
            .flex_none()
            .w(self.size(52.))
            .h_full()
            .px(self.size(4.))
            .pt(self.size(6.))
            .bg(theme.sidebar)
            .border_r(self.size(theme.border_width))
            .border_color(theme.seam)
            .child(
                h_flex()
                    .px(self.size(2.))
                    .pb(self.size(6.))
                    .gap(self.size(3.))
                    .child(self.dot(4., theme.red))
                    .child(self.dot(4., theme.yellow))
                    .child(self.dot(4., theme.green)),
            )
            .child(row(theme.accent, 20., theme.text).bg(theme.row_selected))
            .child(
                self.bar(12., theme.dim)
                    .mt(self.size(7.))
                    .mb(self.size(3.))
                    .ml(self.size(4.)),
            )
            .child(row(theme.yellow, 24., theme.muted))
            .child(row(theme.blue, 18., theme.muted))
            .child(row(theme.magenta, 26., theme.muted))
            .child(row(theme.green, 21., theme.muted))
    }

    fn host_list(&self) -> Div {
        let theme = self.theme;
        let row = |icon: Hsla, name: f32, address: f32| {
            h_flex()
                .h(self.size(11.))
                .items_center()
                .child(self.icon(icon))
                .child(
                    div()
                        .w(self.size(40.))
                        .pl(self.size(5.))
                        .child(self.bar(name, theme.text)),
                )
                .child(self.bar(address, theme.dim))
        };
        let search = h_flex()
            .h(self.size(10.))
            .px(self.size(4.))
            .items_center()
            .rounded(self.radius(theme.radius_control))
            .border(self.size(theme.border_width))
            .border_color(theme.border)
            .bg(theme.control)
            .child(self.bar(34., theme.dim));
        let button = h_flex()
            .h(self.size(9.))
            .px(self.size(5.))
            .items_center()
            .rounded(self.radius(theme.radius_button))
            .bg(theme.primary)
            .child(self.bar(16., theme.primary_text));
        let title = h_flex()
            .py(self.size(5.))
            .items_center()
            .justify_between()
            .child(self.bar(24., theme.text).h(self.size(4.)))
            .child(button);
        v_flex()
            .flex_1()
            .px(self.size(6.))
            .pt(self.size(5.))
            .bg(theme.list)
            .child(search)
            .child(title)
            .child(row(theme.yellow, 26., 40.).child(self.dot(4., theme.success).ml(self.size(5.))))
            .child(row(theme.red, 20., 32.))
            .child(row(theme.blue, 24., 36.))
    }

    fn terminal(&self) -> Div {
        let theme = self.theme;
        let output = theme.terminal_text.opacity(0.55);
        let line = || h_flex().gap(self.size(3.)).items_center();
        let prompt = || {
            line()
                .child(self.bar(24., theme.green))
                .child(self.bar(14., theme.blue))
        };
        v_flex()
            .flex_none()
            .h(self.size(40.))
            .px(self.size(6.))
            .pt(self.size(6.))
            .gap(self.size(4.5))
            .bg(theme.terminal)
            .border_t(self.size(theme.border_width))
            .border_color(theme.seam)
            .child(prompt().child(self.bar(32., theme.terminal_text)))
            .child(
                line()
                    .child(self.bar(18., output))
                    .child(self.bar(28., output)),
            )
            .child(
                line()
                    .child(self.bar(26., output))
                    .child(self.bar(12., output)),
            )
            .child(
                prompt().child(
                    div()
                        .w(self.size(3.))
                        .h(self.size(5.))
                        .bg(theme.terminal_cursor),
                ),
            )
    }
}

/// The app window in `theme`, `width` pixels wide at 100% interface scale.
pub fn miniature(theme: &ThemePreview, width: f32) -> Div {
    let pen = Pen {
        theme,
        scale: width / DRAWN_WIDTH,
    };
    let radius = pen.size(theme.radius_control);
    // overflow_hidden clips to a plain rectangle, so the corner panes round themselves.
    let inner = pen.size((theme.radius_control - theme.border_width).max(0.));
    h_flex()
        .flex_none()
        .w(rems_from_px(width))
        .h(rems_from_px(width * HEIGHT_RATIO))
        .items_stretch()
        .rounded(radius)
        .border(pen.size(theme.border_width))
        .border_color(theme.border)
        .child(pen.sidebar().rounded_l(inner))
        .child(
            v_flex()
                .flex_1()
                .child(pen.host_list().rounded_tr(inner))
                .child(pen.terminal().rounded_br(inner)),
        )
}

/// The left half of `left` next to the right half of `right`.
pub fn split_miniature(left: &ThemePreview, right: &ThemePreview, width: f32) -> Div {
    let half = || {
        div()
            .relative()
            .w(rems_from_px(width / 2.))
            .h_full()
            .overflow_hidden()
    };
    h_flex()
        .h(rems_from_px(width * HEIGHT_RATIO))
        .child(half().child(miniature(left, width).absolute().top_0().left_0()))
        .child(half().child(miniature(right, width).absolute().top_0().right_0()))
}

/// A picture with its name under it, to pick by a click or the keyboard.
pub fn card(
    id: impl Into<ElementId>,
    picture: impl IntoElement,
    label: impl Into<SharedString>,
    is_current: bool,
) -> Stateful<Div> {
    let id = id.into();
    let group = SharedString::from(id.to_string());
    let radius = crate::theme::control_radius() + 2.;
    let frame = div()
        .p(rems_from_px(2.))
        .rounded(rems_from_px(radius))
        .border(rems_from_px(1.5))
        .map(|el| {
            if is_current {
                el.border_color(crate::theme::accent())
            } else {
                el.border_color(gpui::transparent_black())
                    .group_hover(group.clone(), |s| {
                        s.border_color(crate::theme::float_border())
                    })
            }
        })
        .child(picture);
    v_flex()
        .id(id)
        .group(group)
        .focusable()
        .tab_stop(true)
        // A click leaves the focus where it was, so Enter still presses Continue.
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
            window.prevent_default()
        })
        .flex_none()
        .items_center()
        .gap(rems_from_px(6.))
        .p(rems_from_px(1.))
        .pb(rems_from_px(4.))
        .rounded(rems_from_px(radius + 2.))
        .border(rems_from_px(1.))
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(crate::theme::focus_ring()))
        .cursor_pointer()
        .text_size(rems_from_px(12.))
        .text_color(if is_current {
            crate::theme::text()
        } else {
            crate::theme::muted_gray()
        })
        .hover(|s| s.text_color(crate::theme::text()))
        .child(frame)
        .child(label.into())
}

/// The width a grid of `columns` takes, with a pixel to spare so that rounding
/// never wraps the last card.
pub fn grid_width(columns: f32) -> f32 {
    columns * (CARD_WIDTH + CARD_GAP) - CARD_GAP + 1.
}

/// How many columns, up to `max`, fit in `width`.
pub fn columns_that_fit(width: f32, max: f32) -> f32 {
    ((width + CARD_GAP) / (CARD_WIDTH + CARD_GAP))
        .floor()
        .clamp(1., max)
}

/// Theme cards in as many columns as fit. `on_pick` gets the theme's id.
pub fn grid(
    themes: &[&ThemePreview],
    current_id: &str,
    on_pick: impl Fn(&str, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    h_flex()
        .flex_wrap()
        .gap_x(rems_from_px(CARD_GAP))
        .gap_y(rems_from_px(8.))
        .children(themes.iter().map(|theme| {
            let id = theme.id.clone();
            let on_pick = on_pick.clone();
            card(
                SharedString::from(format!("theme-card-{id}")),
                miniature(theme, CARD_PICTURE_WIDTH),
                theme.name.clone(),
                id == current_id,
            )
            .on_click(move |_, window, cx| on_pick(&id, window, cx))
        }))
}
