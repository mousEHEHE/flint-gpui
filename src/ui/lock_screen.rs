use gpui::prelude::*;
use gpui::{div, AnyElement, App, Div, ElementId, Entity, Hsla, SharedString, Stateful, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    spinner::Spinner,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};

use crate::ui::controls::{self, TabStop as _};
use crate::ui::rems_from_px;
use crate::ui::window_chrome::{self, TITLE_BAR_HEIGHT};

const COLUMN_WIDTH: f32 = 300.;
const CONTROL_HEIGHT: f32 = 30.;
/// One line of links, 28px above the window's edge: with it, the footer is as
/// high as the title bar (44px).
const FOOTER_LINE: f32 = 16.;
/// Below this window height the links are hidden: the column wins.
const FOOTER_MIN_WINDOW_HEIGHT: f32 = 480.;

/// The way to the first vault: the onboarding screens, the password, the phrase.
pub const SETUP_STEPS: usize = 6;
pub const PASSWORD_STEP: usize = 4;
pub const PHRASE_STEP: usize = 5;

/// The whole window while the vault is locked: a bare title bar, the content
/// centred in the window, and the optional links pinned to the bottom.
pub fn screen(content: impl IntoElement, footer: Option<AnyElement>, window: &Window) -> Div {
    let is_tall_enough = f32::from(window.viewport_size().height) >= FOOTER_MIN_WINDOW_HEIGHT;
    v_flex()
        .size_full()
        .bg(crate::theme::sidebar_background())
        .child(window_chrome::bare_title_bar(window))
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .items_center()
                .justify_center()
                .child(content),
        )
        // As high as the title bar, so the content stays centred in the window.
        .child(
            h_flex()
                .flex_none()
                .h(TITLE_BAR_HEIGHT)
                .items_start()
                .justify_center()
                .when(is_tall_enough, |el| el.children(footer)),
        )
}

/// As high as its content, and scrolls when the window is too low for it.
pub fn scroll_area(id: &'static str, content: impl IntoElement) -> Stateful<Div> {
    v_flex()
        .id(id)
        .w_full()
        .min_h_0()
        .overflow_y_scroll()
        .items_center()
        .child(div().flex_none().child(content))
}

/// The column the lock-screen forms are laid out in.
pub fn column() -> Div {
    v_flex().w(rems_from_px(COLUMN_WIDTH)).gap(rems_from_px(8.))
}

pub fn header(title: impl Into<SharedString>, subtitle: Option<&'static str>, cx: &App) -> Div {
    v_flex()
        .gap(rems_from_px(4.))
        .pb(rems_from_px(4.))
        .child(
            div()
                .text_size(rems_from_px(20.))
                .text_center()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(crate::theme::text())
                .child(title.into()),
        )
        .when_some(subtitle, |el, subtitle| {
            el.child(note(subtitle, cx.theme().muted_foreground))
        })
}

/// Small text under or between the fields: hints, counters and errors.
pub fn note(text: impl Into<SharedString>, color: Hsla) -> Div {
    controls::status_line(text, color).text_center()
}

/// A 30px single-line outlined field that shows focus as a 1px accent border, not
/// gpui-component's ring: that ring is on whenever the input draws its own
/// border, so the input is drawn bare inside this box (as the host form does).
pub fn field(input: &Entity<InputState>, is_masked: bool, window: &Window, cx: &App) -> Div {
    field_box(input, window, cx)
        .h(rems_from_px(CONTROL_HEIGHT))
        .child(bare_input(input, is_masked))
}

fn bare_input(input: &Entity<InputState>, is_masked: bool) -> Input {
    let bare = Input::new(input).small().appearance(false).px_0().h_full();
    if is_masked {
        bare.mask_toggle()
    } else {
        bare
    }
}

/// The frame of a field: no fill, 1px border, accent while focused.
pub fn field_box(input_focus: &impl gpui::Focusable, window: &Window, cx: &App) -> Div {
    let is_focused = input_focus.focus_handle(cx).contains_focused(window, cx);
    let border = if is_focused {
        crate::theme::accent()
    } else {
        crate::theme::field_border()
    };
    h_flex()
        .w_full()
        .px(rems_from_px(9.))
        .items_center()
        .rounded(rems_from_px(crate::theme::control_radius()))
        .border(rems_from_px(crate::theme::border_width().max(1.)))
        .border_color(border)
        .text_size(rems_from_px(13.))
}

/// Shown wherever sync is offered: what people ask first is "does it cost" and "can you read it".
pub fn sync_promise(cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .gap(rems_from_px(8.))
        .px(rems_from_px(10.))
        .py(rems_from_px(8.))
        .rounded(rems_from_px(crate::theme::control_radius()))
        .border_1()
        .border_color(crate::theme::border())
        .bg(crate::theme::card())
        .child(
            Icon::empty()
                .path("icons/shield-check.svg")
                .size(rems_from_px(16.))
                .text_color(crate::theme::text_dim()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(rems_from_px(13.))
                .text_color(theme.foreground)
                .child("Free. Encrypted on your device, so even our server can't read it."),
        )
}

pub fn error(text: &str, cx: &App) -> Div {
    note(text.to_string(), cx.theme().danger)
}

/// The row of navigation links at the bottom of the window.
pub fn footer(links: Vec<Stateful<Div>>) -> AnyElement {
    h_flex()
        .gap(rems_from_px(20.))
        .items_center()
        .children(links)
        .into_any_element()
}

/// A dot for every step to the first vault, and the link back where there is one.
pub fn setup_footer(step: usize, back: Option<Stateful<Div>>) -> AnyElement {
    let dots = h_flex()
        .gap(rems_from_px(6.))
        .children((0..SETUP_STEPS).map(|ix| {
            div()
                .size(rems_from_px(6.))
                .rounded_full()
                .bg(if ix == step {
                    crate::theme::accent()
                } else {
                    crate::theme::text_dim().opacity(0.4)
                })
        }));
    // Equal sides keep the dots in the middle with and without the link.
    let side = || h_flex().w(rems_from_px(60.)).h(rems_from_px(FOOTER_LINE));
    h_flex()
        .gap(rems_from_px(20.))
        .items_center()
        .child(side().justify_end().children(back))
        .child(dots)
        .child(side())
        .into_any_element()
}

/// A bottom link: a dim lead-in (may be empty) and the action in accent.
pub fn footer_link(
    id: impl Into<ElementId>,
    dim: &'static str,
    action: &'static str,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .tab_stop_ring()
        .rounded(rems_from_px(crate::theme::row_radius()))
        .h(rems_from_px(FOOTER_LINE))
        .gap(rems_from_px(4.))
        .text_size(rems_from_px(12.))
        .cursor_pointer()
        .hover(|s| s.opacity(0.8))
        .when(!dim.is_empty(), |el| {
            el.child(div().text_color(crate::theme::text_dim()).child(dim))
        })
        .child(div().text_color(crate::theme::accent()).child(action))
}

/// The label of a main button that Enter in the field above also presses.
pub fn enter_label(label: &'static str) -> Div {
    h_flex().gap(rems_from_px(6.)).child(label).child(
        Icon::empty()
            .path("icons/corner-down-left.svg")
            .size(rems_from_px(13.))
            .opacity(0.6),
    )
}

/// A full-width primary button.
pub fn primary_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .primary()
        .w_full()
        .h(controls::button_height())
}

/// A full-width button that is quiet until the step has what it needs, then primary.
pub fn submit_button(id: impl Into<ElementId>, is_ready: bool) -> Button {
    Button::new(id)
        .small()
        .w_full()
        .h(controls::button_height())
        .when(is_ready, |button| button.primary())
        // Lighter than the glass behind it; the stock quiet fill reads as a dark slab here.
        .when(!is_ready, |button| button.bg(crate::theme::row_selected()))
}

/// What shows while the vault is being created or opened.
pub fn working(label: impl Into<SharedString>, cx: &App) -> AnyElement {
    v_flex()
        .gap(rems_from_px(8.))
        .items_center()
        .child(Spinner::new())
        .child(note(label, cx.theme().muted_foreground))
        .into_any_element()
}
