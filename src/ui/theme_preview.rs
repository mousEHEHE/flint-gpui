//! A small picture of the app window in a given theme, drawn from blocks in
//! that theme's own colours, and the cards to pick a theme by it.

use gpui::prelude::*;
use gpui::{div, AnyElement, App, Div, Hsla, Rems, SharedString, Stateful, Window};
use gpui_component::{h_flex, v_flex};

use crate::theme::ThemePreview;
use crate::ui::rems_from_px;

/// The sizes below are drawn for this width; `Pen` scales them to the real one.
const DRAWN_WIDTH: f32 = 190.;
const HEIGHT_RATIO: f32 = 0.625;
/// Theme radii are for real controls, about this much larger than the drawn ones.
const RADIUS_SCALE: f32 = 0.4;
/// The size of a card on the first-run screen.
pub const CARD_PICTURE_WIDTH: f32 = 182.;
pub const CARD_GAP: f32 = 20.;
/// The ring of the chosen card, then the one that shows the keyboard focus.
const RING: f32 = 2.;
const CARD_EDGE: f32 = RING + 2.;

/// The size of a host's row in the picture, as drawn.
pub const HOST_ROW_WIDTH: f32 = 82.;
pub const HOST_ROW_HEIGHT: f32 = 11.;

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
                    .pb(self.size(5.))
                    .gap(self.size(3.))
                    .child(self.dot(4., theme.red))
                    .child(self.dot(4., theme.yellow))
                    .child(self.dot(4., theme.green)),
            )
            .child(
                h_flex()
                    .h(self.size(10.))
                    .mb(self.size(3.))
                    .px(self.size(4.))
                    .items_center()
                    .rounded(self.radius(theme.radius_row))
                    .bg(theme.control)
                    .child(self.bar(18., theme.dim)),
            )
            .child(row(theme.accent, 20., theme.text).bg(theme.row_selected))
            .child(
                self.bar(12., theme.dim)
                    .mt(self.size(6.))
                    .mb(self.size(3.))
                    .ml(self.size(4.)),
            )
            .child(row(theme.yellow, 24., theme.muted))
            .child(row(theme.blue, 18., theme.muted))
            .child(row(theme.magenta, 26., theme.muted))
            .child(row(theme.green, 21., theme.muted))
    }

    /// `last_row` takes the place of the last host.
    fn host_list(&self, last_row: Option<AnyElement>) -> Div {
        let theme = self.theme;
        let row = |icon: Hsla, name: f32, address: f32| {
            h_flex()
                .h(self.size(HOST_ROW_HEIGHT))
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
        let button = h_flex()
            .h(self.size(9.))
            .px(self.size(5.))
            .items_center()
            .rounded(self.radius(theme.radius_button))
            .bg(theme.primary)
            .child(self.bar(16., theme.primary_text));
        let title = h_flex()
            .h(self.size(17.))
            .px(self.size(6.))
            .border_b(self.size(theme.border_width))
            .border_color(theme.seam)
            .items_center()
            .justify_between()
            .child(self.bar(24., theme.text).h(self.size(4.)))
            .child(button);
        let group = h_flex()
            .h(self.size(9.))
            .mx(self.size(-3.))
            .px(self.size(3.))
            .items_center()
            .rounded(self.radius(theme.radius_row))
            .bg(theme.control)
            .child(self.bar(18., theme.muted));
        let last_row = match last_row {
            Some(row) => div()
                .w(self.size(HOST_ROW_WIDTH))
                .h(self.size(HOST_ROW_HEIGHT))
                .child(row),
            None => row(theme.blue, 24., 36.),
        };
        let hosts = v_flex()
            .px(self.size(6.))
            .pt(self.size(4.))
            .gap(self.size(1.))
            .child(group)
            .child(row(theme.yellow, 26., 40.).child(self.dot(4., theme.success).ml(self.size(5.))))
            .child(row(theme.red, 20., 32.))
            .child(last_row);
        v_flex().flex_1().bg(theme.list).child(title).child(hosts)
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

/// How rounded a host's icon and its text bars are, as drawn.
pub fn host_row_radii(theme: &ThemePreview) -> (f32, f32) {
    let icon = theme.radius_control * RADIUS_SCALE;
    (icon.min(3.), theme.radius_control.min(3.) * RADIUS_SCALE)
}

/// The app window in `theme`, `width` pixels wide at 100% interface scale.
pub fn miniature(theme: &ThemePreview, width: f32) -> Div {
    draw(theme, width, None)
}

/// [`miniature`] with `last_row` in place of the last host in its list.
pub fn miniature_with(theme: &ThemePreview, width: f32, last_row: AnyElement) -> Div {
    draw(theme, width, Some(last_row))
}

fn draw(theme: &ThemePreview, width: f32, last_row: Option<AnyElement>) -> Div {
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
                .child(pen.host_list(last_row).rounded_tr(inner))
                .child(pen.terminal().rounded_br(inner)),
        )
}

/// A picture with its name under it, to pick by a click or the keyboard.
fn card(theme: &ThemePreview, picture_width: f32, is_current: bool) -> Stateful<Div> {
    let id = SharedString::from(format!("theme-card-{}", theme.id));
    // The rings follow the corners of the picture, which each theme rounds its own way.
    let picture_radius = theme.radius_control * picture_width / DRAWN_WIDTH;
    let frame = div()
        .rounded(rems_from_px(picture_radius + RING))
        .border(rems_from_px(RING))
        .map(|el| {
            if is_current {
                el.border_color(crate::theme::accent())
            } else {
                el.border_color(gpui::transparent_black())
                    .group_hover(id.clone(), |s| s.border_color(crate::theme::float_border()))
            }
        })
        // Rounding may leave the card a pixel narrower than the picture and its rings.
        .max_w_full()
        .child(miniature(theme, picture_width).max_w_full());
    v_flex()
        .id(id.clone())
        .group(id)
        .focusable()
        .tab_stop(true)
        // A click leaves the focus where it was, so Enter still presses Continue.
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
            window.prevent_default()
        })
        .flex_none()
        // The same for every card, however long the theme's name is.
        .w(rems_from_px(picture_width + 2. * CARD_EDGE))
        .items_center()
        .gap(rems_from_px(5.))
        .p(rems_from_px(1.))
        .pb(rems_from_px(4.))
        .rounded(rems_from_px(picture_radius + CARD_EDGE))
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
        .child(div().max_w_full().truncate().child(theme.name.clone()))
}

/// The width a first-run grid of `columns` takes.
pub fn grid_width(columns: f32) -> f32 {
    columns * (CARD_PICTURE_WIDTH + CARD_GAP) - CARD_GAP
}

/// How many columns, up to `max`, fit in `width`.
pub fn columns_that_fit(width: f32, max: f32) -> f32 {
    ((width + CARD_GAP) / (CARD_PICTURE_WIDTH + CARD_GAP))
        .floor()
        .clamp(1., max)
}

/// Theme cards in as many columns as fit, with `gap` between two pictures. The outer pictures
/// touch the edges of the grid, only their rings reach past it. `on_pick` gets the theme's id.
pub fn grid(
    themes: &[&ThemePreview],
    current_id: &str,
    picture_width: f32,
    gap: f32,
    on_pick: impl Fn(&str, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    h_flex()
        .flex_wrap()
        .ml(rems_from_px(-CARD_EDGE))
        // A pixel more, so that rounding never wraps the last card.
        .mr(rems_from_px(-CARD_EDGE - 1.))
        .gap_x(rems_from_px(gap - 2. * CARD_EDGE))
        .gap_y(rems_from_px(8.))
        .children(themes.iter().map(|theme| {
            let id = theme.id.clone();
            let on_pick = on_pick.clone();
            card(theme, picture_width, id == current_id)
                .on_click(move |_, window, cx| on_pick(&id, window, cx))
        }))
}
