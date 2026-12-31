use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    div, AnyElement, App, Div, ElementId, Entity, Global, Hsla, SharedString, Stateful, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Enter, Input, InputState},
    spinner::Spinner,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};

use crate::ui::controls::{self, TabStop as _};
use crate::ui::window_chrome::{self, TITLE_BAR_HEIGHT};
use crate::ui::{motion, rems_from_px};

const COLUMN_WIDTH: f32 = 300.;
const CONTROL_HEIGHT: f32 = 30.;
/// One line of links, 28px above the window's edge: with it, the footer is as
/// high as the title bar (44px).
const FOOTER_LINE: f32 = 16.;
/// Below this window height the links are hidden: the column wins.
const FOOTER_MIN_WINDOW_HEIGHT: f32 = 480.;

/// The way to the first vault: the onboarding screens, the password, the phrase.
pub const SETUP_STEPS: usize = 4;
pub const PASSWORD_STEP: usize = 2;
pub const PHRASE_STEP: usize = 3;

/// How long the way from one step to the next is on screen.
const TURN: Duration = Duration::from_millis(300);
/// How far a step comes in from and goes away to.
const TURN_SHIFT: f32 = 36.;
const DOT: f32 = 6.;
const DOT_PITCH: f32 = 2. * DOT;

/// The last change of the setup's step. Global: the steps are in three views.
#[derive(Default)]
struct LastTurn {
    from: usize,
    to: Option<usize>,
    started: Option<Instant>,
}

impl Global for LastTurn {}

/// The way from the step `from` to the one that shows, `t` (0 to 1) of it done.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub from: usize,
    to: usize,
    t: f32,
}

/// Every step calls it as it draws. It keeps the window drawing until the turn ends.
pub fn turn(step: usize, window: &mut Window, cx: &mut App) -> Turn {
    let is_still = cx.reduce_motion();
    let last = cx.default_global::<LastTurn>();
    if last.to != Some(step) {
        last.started = last.to.is_some().then(Instant::now);
        last.from = last.to.unwrap_or(step);
        last.to = Some(step);
    }
    let t = match last.started {
        Some(started) if !is_still => started.elapsed().as_secs_f32() / TURN.as_secs_f32(),
        _ => 1.,
    };
    let turn = Turn {
        from: last.from,
        to: step,
        t: t.min(1.),
    };
    if turn.is_on() {
        window.request_animation_frame();
    }
    turn
}

impl Turn {
    pub fn is_on(&self) -> bool {
        self.t < 1.
    }

    /// How much of the step that shows is there. It comes when the other is nearly
    /// gone, or at once where the other is in another view and does not show.
    fn coming(&self) -> f32 {
        let has_other = self.from.max(self.to) < PASSWORD_STEP;
        let start = if has_other { 0.3 } else { 0. };
        1. - (1. - ((self.t - start) / (1. - start)).max(0.)).powi(3)
    }

    /// How much of the step before is still there.
    fn leaving(&self) -> f32 {
        1. - motion::part(self.t, 0., 0.4)
    }

    /// How much is there of a thing that only some steps have.
    pub fn presence(&self, is_on_this_step: bool, was_on_the_last: bool) -> f32 {
        match (is_on_this_step, was_on_the_last) {
            (true, true) => 1.,
            (true, false) => self.coming(),
            (false, true) => self.leaving(),
            (false, false) => 0.,
        }
    }

    /// Where the mark of the step is over the dots, and its width: its front goes
    /// ahead and its back catches up.
    fn mark(&self) -> (f32, f32) {
        let place = |t| self.from as f32 + (self.to as f32 - self.from as f32) * t;
        let front = place(motion::part(self.t, 0., 0.7));
        let back = place(motion::part(self.t, 0.3, 1.));
        let width = (front - back).abs() * DOT_PITCH + DOT;
        (front.min(back) * DOT_PITCH, width)
    }

    /// Moves `content` aside by what is not there of it: the way on goes to the left.
    pub fn moved(&self, content: Div, is_leaving: bool, window: &Window) -> Div {
        if !self.is_on() {
            return content;
        }
        let forward = if self.to > self.from { 1. } else { -1. };
        let (presence, side) = if is_leaving {
            (self.leaving(), -forward)
        } else {
            (self.coming(), forward)
        };
        let shift = window.rem_size() * rems_from_px(TURN_SHIFT).0;
        // Whole pixels: all of it then moves as one.
        let left = window.pixel_snap(shift * side * (1. - presence));
        content.relative().left(left).opacity(presence)
    }
}

/// The whole window while the vault is locked: a bare title bar, the content
/// centred in the window, and the optional links pinned to the bottom.
pub fn screen(content: impl IntoElement, footer: Option<AnyElement>, window: &Window) -> Div {
    let is_tall_enough = f32::from(window.viewport_size().height) >= FOOTER_MIN_WINDOW_HEIGHT;
    v_flex()
        .size_full()
        .bg(crate::theme::sidebar_background())
        // The field has submitted already. Passed on, the key would be typed into the
        // field that has the focus now, and that "change" clears the error.
        .on_action(|_: &Enter, _, _| {})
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

/// [`column`] with the app's mark over it, a little above the middle of the window.
pub fn marked_column(cx: &App) -> Div {
    column()
        .pb(rems_from_px(40.))
        .child(
            h_flex()
                .pb(rems_from_px(4.))
                .justify_center()
                .child(crate::app_icon::picture(
                    crate::app_icon::current_path(cx),
                    56.,
                )),
        )
}

pub fn header(title: impl Into<SharedString>, subtitle: Option<&'static str>) -> Div {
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
            el.child(note(subtitle, crate::theme::muted_gray()))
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

pub fn error(text: &str, cx: &App) -> Div {
    note(text.to_string(), cx.theme().danger)
}

/// The line for an error between the fields and the button. Its room is always there, so
/// that a message does not move the form.
pub fn error_line(text: Option<&str>, cx: &App) -> Div {
    div()
        .min_h(rems_from_px(16.))
        .my(rems_from_px(-3.))
        .children(text.map(|text| error(text, cx)))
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
/// The mark of the step flows from one dot to the next.
pub fn setup_footer(
    step: usize,
    back: Option<Stateful<Div>>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (left, width) = turn(step, window, cx).mark();
    let dot = || div().h(rems_from_px(DOT)).rounded_full();
    let dots = h_flex()
        .relative()
        .gap(rems_from_px(DOT_PITCH - DOT))
        .children((0..SETUP_STEPS).map(|_| {
            dot()
                .w(rems_from_px(DOT))
                .bg(crate::theme::text_dim().opacity(0.4))
        }))
        .child(
            dot()
                .absolute()
                .left(rems_from_px(left))
                .w(rems_from_px(width))
                .bg(crate::theme::accent()),
        );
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

/// What shows while the vault is being created or opened.
pub fn working(label: impl Into<SharedString>) -> AnyElement {
    v_flex()
        .gap(rems_from_px(8.))
        .items_center()
        .child(Spinner::new())
        .child(note(label, crate::theme::muted_gray()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_starts_on_the_old_step_and_ends_on_the_new_one() {
        for (from, to) in [(1, 2), (2, 1), (0, 4), (4, 5), (5, 4)] {
            let at = |t| Turn { from, to, t };
            assert_eq!((at(0.).leaving(), at(0.).coming()), (1., 0.));
            assert_eq!((at(1.).leaving(), at(1.).coming()), (0., 1.));
            assert_eq!(at(0.).mark(), (from as f32 * DOT_PITCH, DOT));
            assert_eq!(at(1.).mark(), (to as f32 * DOT_PITCH, DOT));
        }
    }
}
