//! The flat pieces settings pages and dialogs are built from: the page column,
//! groups of rows, and the controls at the right end of a row.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, px, AnyElement, AnyView, App, Context, Div, ElementId, Entity, Focusable as _,
    MouseButton, SharedString, Stateful, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, TextareaState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectState},
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _,
};

use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::theme as flint_theme;
use crate::ui::context_menu::{ContextMenuItem, PopoverMenu};
use crate::ui::{raise, rems_from_px};

pub(crate) const PAGE_WIDTH: f32 = 640.;
pub(crate) const PAGE_MARGIN: f32 = 48.;
/// Room on the right when the window is narrower than the column.
pub(crate) const PAGE_END: f32 = 24.;
/// Side padding of every row in a card.
pub(crate) const ROW_INSET: f32 = 16.;
/// How far a hover or selection plate reaches past the text on both sides. It stays
/// `PLATE_GAP` away from the card's edges and the lines between rows.
pub(crate) const PLATE_OUTSET: f32 = ROW_INSET - PLATE_GAP;
pub(crate) const PLATE_GAP: f32 = 4.;
/// The least height of a row, one line of text with room around it.
pub(crate) const ROW_HEIGHT: f32 = 46.;
/// Space above a group. The page's first one stands closer to the title.
const GROUP_SPACE: f32 = 28.;
const FIRST_GROUP_SPACE: f32 = 20.;
/// The width of a text field at the end of a row.
pub(crate) const CONTROL_WIDTH: f32 = 220.;
const FONT_MENU_WIDTH: f32 = 280.;
/// Wider than this a tooltip wraps.
const TOOLTIP_WIDTH: f32 = 380.;
/// More of a long tooltip would not fit the smallest window.
const TOOLTIP_LINES: usize = 20;
/// The `group` name of a list row, for the actions shown on hover.
pub(crate) const LIST_ROW_GROUP: &str = "list-row";

/// A tooltip for text of any length, such as a command line or an error.
pub(crate) fn long_tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        let text = text.clone();
        Tooltip::element(move |_, _| {
            div()
                .max_w(rems_from_px(TOOLTIP_WIDTH))
                .line_clamp(TOOLTIP_LINES)
                .text_ellipsis()
                .child(text.clone())
        })
        .build(window, cx)
    }
}

/// Makes a hand-made button reachable with Tab. While it has the focus, gpui
/// turns Enter and Space into its `on_click`.
pub(crate) trait TabStop: Sized {
    fn tab_stop_ring(self) -> Self;

    /// The same, but a mouse press leaves the focus where it is: typing goes on
    /// in the terminal after a click.
    fn tab_button(self) -> Self;

    /// For a button that acts on mouse-down, so has no `on_click` to press.
    fn on_key_press(self, on_press: impl Fn(&(), &mut Window, &mut App) + 'static) -> Self;
}

impl TabStop for Stateful<Div> {
    fn tab_stop_ring(self) -> Self {
        self.focusable()
            .tab_stop(true)
            .focus_visible(|s| s.border_1().border_color(flint_theme::focus_ring()))
    }

    fn tab_button(self) -> Self {
        self.tab_stop_ring()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
    }

    fn on_key_press(self, on_press: impl Fn(&(), &mut Window, &mut App) + 'static) -> Self {
        self.on_click(move |event, window, cx| {
            if event.is_keyboard() {
                on_press(&(), window, cx);
            }
        })
    }
}

/// A page in one column: scrolls as a whole, title included.
pub(crate) fn page(
    id: &'static str,
    title: impl IntoElement,
    content: impl IntoElement,
) -> Stateful<Div> {
    div()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .child(
            v_flex()
                .w_full()
                .max_w(rems_from_px(PAGE_MARGIN + PAGE_WIDTH + PAGE_END))
                .pl(rems_from_px(PAGE_MARGIN))
                .pr(rems_from_px(PAGE_END))
                .pt(rems_from_px(20.))
                .pb(rems_from_px(32.))
                .flex_none()
                .child(title)
                .child(
                    div()
                        .mt(rems_from_px(FIRST_GROUP_SPACE - GROUP_SPACE))
                        .child(content),
                ),
        )
}

/// The title row of a page: the title, then the actions the caller adds,
/// 8px apart, at the column's right edge.
pub(crate) fn title_row(title: impl IntoElement) -> Div {
    h_flex()
        .min_h(button_height())
        .gap(rems_from_px(8.))
        .items_center()
        .child(h_flex().flex_1().min_w_0().items_center().child(title))
}

pub(crate) fn page_title(title: impl Into<SharedString>) -> Div {
    div()
        .text_size(rems_from_px(20.))
        .line_height(rems_from_px(28.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(flint_theme::text())
        .child(title.into())
}

/// A card of rows with a label above it.
pub(crate) fn group(label: impl Into<SharedString>, rows: Vec<AnyElement>) -> Div {
    let label = label.into();
    headed_group((!label.is_empty()).then(|| group_heading(label)), rows)
}

/// [`group`] with more than plain text for its heading.
pub(crate) fn headed_group(heading: Option<Div>, rows: Vec<AnyElement>) -> Div {
    v_flex()
        .mt(rems_from_px(GROUP_SPACE))
        .children(heading)
        .child(group_body(rows))
}

pub(crate) fn group_heading(label: impl Into<SharedString>) -> Div {
    h_flex()
        .mb(rems_from_px(8.))
        .gap(rems_from_px(8.))
        .items_center()
        .text_size(rems_from_px(13.))
        .line_height(rems_from_px(18.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(flint_theme::muted_gray())
        .child(label.into())
}

/// A line between two rows, none above the first or below the last.
pub(crate) fn with_hairlines(rows: Vec<AnyElement>) -> impl Iterator<Item = Div> {
    rows.into_iter().enumerate().map(|(ix, row)| {
        div()
            .when(ix > 0, |el| {
                el.border_t_1().border_color(flint_theme::border())
            })
            .child(row)
    })
}

/// The small label over a boxed group or a list outside Settings.
pub(crate) fn group_label(label: impl Into<SharedString>) -> Div {
    h_flex()
        .h(rems_from_px(20.))
        .mx(rems_from_px(2.))
        .mb(rems_from_px(6.))
        .gap(rems_from_px(6.))
        .items_center()
        .text_size(rems_from_px(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(flint_theme::muted_gray())
        .child(label.into())
}

/// Rows on a card, with a hairline between two rows.
pub(crate) fn group_body(rows: Vec<AnyElement>) -> Div {
    raise(v_flex())
        .rounded(rems_from_px(flint_theme::control_radius() + 2.))
        .children(with_hairlines(rows).map(|row| row.px(rems_from_px(ROW_INSET))))
}

/// Label and optional description on the left, the control on the right.
pub(crate) fn row(
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    labelled_row(row_label(label), description, control)
}

pub(crate) fn row_label(label: impl Into<SharedString>) -> Div {
    div()
        .text_size(rems_from_px(13.))
        .text_color(flint_theme::text())
        .child(label.into())
}

/// A row's label with the shortcuts of what the row does.
pub(crate) fn label_with_keys(
    label: impl Into<SharedString>,
    keys: impl IntoIterator<Item = SharedString>,
) -> Div {
    h_flex()
        .gap(rems_from_px(8.))
        .child(row_label(label))
        .children(
            keys.into_iter()
                .map(|keys| row_label(keys).text_color(flint_theme::text_dim())),
        )
}

/// [`row`] with more than plain text for its label.
pub(crate) fn labelled_row(
    label: impl IntoElement,
    description: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    h_flex()
        .min_h(rems_from_px(ROW_HEIGHT))
        .py(rems_from_px(10.))
        .gap(rems_from_px(24.))
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(label)
                .children(description.map(description_text)),
        )
        .child(
            h_flex()
                .flex_none()
                .gap(rems_from_px(8.))
                .items_center()
                .child(control),
        )
}

/// A row with free content, for forms and lists that are not label + control.
pub(crate) fn block(content: impl IntoElement) -> Div {
    v_flex()
        .py(rems_from_px(12.))
        .gap(rems_from_px(8.))
        .child(content)
}

pub(crate) fn description_text(text: impl Into<SharedString>) -> Div {
    div()
        .mt(rems_from_px(2.))
        .text_size(rems_from_px(12.))
        .line_height(rems_from_px(17.))
        .text_color(flint_theme::muted_gray())
        .child(text.into())
}

pub(crate) fn error_text(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(rems_from_px(12.))
        .text_color(cx.theme().danger)
        .child(text.into())
}

pub(crate) fn switch(
    id: impl Into<ElementId>,
    is_on: bool,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> gpui_component::switch::Switch {
    gpui_component::switch::Switch::new(id)
        .small()
        .checked(is_on)
        .color(flint_theme::switch_on())
        .on_click(move |is_on: &bool, window, cx| on_change(*is_on, window, cx))
}

/// A tick box. The caller adds `.on_click` unless a parent row handles it.
pub(crate) fn checkbox(
    id: impl Into<ElementId>,
    is_checked: bool,
    is_disabled: bool,
) -> Stateful<Div> {
    let accent = flint_theme::accent();
    let border = flint_theme::text_dim().opacity(0.45);
    let border_hover = flint_theme::text_dim().opacity(0.75);
    div()
        .id(id)
        .size(rems_from_px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(4.))
        .border_1()
        .border_color(if is_checked { accent } else { border })
        .bg(if is_checked {
            accent
        } else {
            flint_theme::field()
        })
        .when(is_disabled, |el| el.opacity(0.45))
        .when(!is_disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.border_color(if is_checked { accent } else { border_hover }))
        })
        .when(is_checked, |el| {
            el.child(
                Icon::new(IconName::Check)
                    .size(rems_from_px(11.))
                    .text_color(flint_theme::accent_ink()),
            )
        })
}

/// One choice out of a few, drawn as one flat control.
pub(crate) fn segmented<T: Copy + PartialEq + 'static>(
    id: impl Into<SharedString>,
    options: Vec<(T, SharedString)>,
    selected: Option<T>,
    on_pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Div {
    segmented_if(true, id, options, selected, on_pick)
}

/// The fill of a segmented control's chosen part. On a light track a darker part would look
/// pressed in, so there it is the card's colour with a shadow.
pub(crate) fn raised(el: Stateful<Div>) -> Stateful<Div> {
    if flint_theme::is_light() {
        el.bg(flint_theme::solid_card()).shadow_xs()
    } else {
        el.bg(flint_theme::element_active())
    }
}

/// Dimmed and out of reach while `is_enabled` is false.
pub(crate) fn segmented_if<T: Copy + PartialEq + 'static>(
    is_enabled: bool,
    id: impl Into<SharedString>,
    options: Vec<(T, SharedString)>,
    selected: Option<T>,
    on_pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Div {
    let id: SharedString = id.into();
    let on_pick = Rc::new(on_pick);
    h_flex()
        .flex_none()
        .when(!is_enabled, |el| {
            el.opacity(flint_theme::disabled_opacity())
        })
        .h(button_height())
        .p(px(1.))
        .gap(px(2.))
        .rounded(rems_from_px(flint_theme::control_radius() + 1.))
        .bg(flint_theme::element())
        .border_1()
        .border_color(control_edge())
        .children(options.into_iter().enumerate().map(|(ix, (value, label))| {
            let is_selected = selected == Some(value);
            let on_pick = on_pick.clone();
            div()
                .id(ElementId::NamedInteger(id.clone(), ix as u64))
                .focusable()
                .tab_stop(is_enabled)
                .h_full()
                .px(rems_from_px(10.))
                .flex()
                .items_center()
                .rounded(rems_from_px(flint_theme::control_radius() - 1.))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.border_color(flint_theme::focus_ring()))
                .text_size(rems_from_px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .map(|el| {
                    if is_selected {
                        el.map(raised).text_color(flint_theme::text())
                    } else {
                        el.text_color(flint_theme::muted_gray())
                    }
                })
                .when(is_enabled && !is_selected, |el| {
                    el.hover(|s| {
                        s.bg(flint_theme::row_hover())
                            .text_color(flint_theme::text())
                    })
                })
                .child(label)
                .when(is_enabled, |el| {
                    el.cursor_pointer()
                        .on_click(move |_, window, cx| on_pick(value, window, cx))
                })
        }))
}

/// − value +, for a number with steps.
pub(crate) fn stepper(
    id: &'static str,
    value: impl Into<SharedString>,
    on_step: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Div {
    let on_step = Rc::new(on_step);
    let button = |is_up: bool| {
        let on_step = on_step.clone();
        let icon = if is_up {
            IconName::Plus
        } else {
            IconName::Minus
        };
        div()
            .id((id, is_up as usize))
            .focusable()
            .tab_stop(true)
            .size(button_height())
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(flint_theme::control_radius()))
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(flint_theme::focus_ring()))
            .text_color(flint_theme::muted_gray())
            .cursor_pointer()
            .hover(|s| {
                s.bg(flint_theme::element_hover())
                    .text_color(flint_theme::text())
            })
            .active(|s| s.bg(flint_theme::element_active()))
            .child(Icon::new(icon).size(rems_from_px(13.)))
            .on_click(move |_, window, cx| on_step(is_up, window, cx))
    };
    h_flex()
        .flex_none()
        .h(button_height())
        .items_center()
        // The icon, not the edge of its button, ends the row.
        .relative()
        .left(rems_from_px(7.))
        .child(button(false))
        .child(
            div()
                .min_w(rems_from_px(44.))
                .text_center()
                .text_size(rems_from_px(13.))
                .text_color(flint_theme::text())
                .child(value.into()),
        )
        .child(button(true))
}

/// gpui-component's small button is 1.5rem, 21px at this app's 14px rem.
pub(crate) fn button_height() -> gpui::Rems {
    rems_from_px(flint_theme::button_height())
}

/// Fills alone mark the controls, except in a theme with thick borders: High Contrast draws
/// its fills in the page's colour.
pub(crate) fn control_edge() -> gpui::Hsla {
    if flint_theme::border_width() > 1. {
        flint_theme::border()
    } else {
        gpui::transparent_black()
    }
}

/// The plain button of a settings row.
pub(crate) fn quiet_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .small()
        .h(button_height())
        .px(rems_from_px(11.))
        // The stock fill matches the page. Styled wins over the variant's normal colours;
        // hover still uses the variant's fill.
        .bg(flint_theme::element())
        .border_color(control_edge())
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(label.into())
}

/// A red text button for a step that removes or ends something. The step
/// itself still asks before it acts, as it did.
pub(crate) fn danger_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_enabled: bool,
    cx: &App,
) -> Stateful<Div> {
    let danger = cx.theme().danger;
    div()
        .id(id)
        .focusable()
        .tab_stop(is_enabled)
        .flex_none()
        .h(button_height())
        .px(rems_from_px(11.))
        .bg(flint_theme::element())
        .flex()
        .items_center()
        .rounded(rems_from_px(flint_theme::button_radius()))
        .border_1()
        .border_color(control_edge())
        .focus_visible(|s| s.border_color(flint_theme::focus_ring()))
        .text_size(rems_from_px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(danger)
        .map(|el| {
            if is_enabled {
                el.cursor_pointer()
                    .hover(move |s| s.bg(danger.opacity(0.1)))
            } else {
                el.opacity(flint_theme::disabled_opacity())
            }
        })
        .child(label.into())
}

/// The height of a form field, and of a segmented control among fields.
pub(crate) fn field_height() -> gpui::Rems {
    rems_from_px(30.)
}

/// A 30px single-line field on the field fill.
pub(crate) fn text_field(input: &Entity<InputState>) -> Input {
    // `Input::h` is for multi-line fields only and does nothing here.
    Styled::h(Input::new(input).small(), field_height())
        .bg(flint_theme::input_fill())
        // Inside a group body the fill alone is too faint to read as a field.
        .border_1()
        .border_color(flint_theme::field_border())
}

/// A placeholder that changes with the language, which Settings can switch while the field
/// is there. `text` is a `key!`.
pub(crate) trait TrPlaceholder: Sized {
    fn tr_placeholder(self, text: &'static str, window: &Window, cx: &mut Context<Self>) -> Self;
}

macro_rules! impl_tr_placeholder {
    ($($state:ty),+) => {$(
        impl TrPlaceholder for $state {
            fn tr_placeholder(
                self,
                text: &'static str,
                window: &Window,
                cx: &mut Context<Self>,
            ) -> Self {
                let mut shown = tr(text);
                cx.observe_global_in::<Preferences>(window, move |state, window, cx| {
                    if shown != tr(text) {
                        shown = tr(text);
                        state.set_placeholder(shown, window, cx);
                    }
                })
                .detach();
                self.placeholder(shown)
            }
        }
    )+};
}
impl_tr_placeholder!(InputState, TextareaState);

/// The filter box of a page's title row, drawn here around a bare input.
pub(crate) fn filter_field(input: &Entity<InputState>, window: &Window, cx: &App) -> Div {
    let is_focused = input.read(cx).focus_handle(cx).is_focused(window);
    h_flex()
        .flex_none()
        .w(rems_from_px(200.))
        .h(button_height())
        .items_center()
        .rounded(rems_from_px(flint_theme::control_radius()))
        .border_1()
        .border_color(if is_focused {
            flint_theme::accent()
        } else {
            flint_theme::field_border()
        })
        .bg(flint_theme::input_fill())
        .child(
            Input::new(input).small().appearance(false).prefix(
                Icon::new(IconName::Search)
                    .size(rems_from_px(14.))
                    .text_color(flint_theme::text_dim()),
            ),
        )
}

/// A quiet button with only an icon. A danger one has red ink.
pub(crate) fn icon_button(
    id: impl Into<ElementId>,
    icon: Icon,
    is_danger: bool,
    cx: &App,
) -> Stateful<Div> {
    let ink = if is_danger {
        cx.theme().danger
    } else {
        flint_theme::muted_gray()
    };
    let hover_ink = if is_danger { ink } else { flint_theme::text() };
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .flex_none()
        .size(button_height())
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(flint_theme::button_radius()))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(flint_theme::focus_ring()))
        .text_color(ink)
        .cursor_pointer()
        .hover(move |s| s.bg(flint_theme::element_hover()).text_color(hover_ink))
        .active(|s| s.bg(flint_theme::element_active()))
        .child(icon.size(rems_from_px(14.)))
}

/// One row of a list. Its text lines up with the other rows of the card, its hover or
/// selection plate reaches past it on both sides. Has its hover set.
pub(crate) fn list_row(id: impl Into<ElementId>, is_selected: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .group(LIST_ROW_GROUP)
        .min_h(rems_from_px(ROW_HEIGHT - 2. * PLATE_GAP))
        .my(rems_from_px(PLATE_GAP))
        .mx(rems_from_px(-PLATE_OUTSET))
        .px(rems_from_px(PLATE_OUTSET))
        .py(rems_from_px(6.))
        .gap(rems_from_px(12.))
        .items_center()
        .rounded(rems_from_px(flint_theme::control_radius()))
        .map(|el| {
            if is_selected {
                el.bg(flint_theme::row_selected())
                    .hover(|s| s.bg(flint_theme::row_selected_hover()))
            } else {
                el.hover(|s| s.bg(flint_theme::row_hover()))
            }
        })
}

/// The icon buttons at the end of a list row: shown on hover or selection,
/// and while Tab is on one of them.
pub(crate) fn row_actions(is_selected: bool) -> Stateful<Div> {
    h_flex()
        .id("row-actions")
        .focusable()
        .flex_none()
        .gap(rems_from_px(2.))
        .items_center()
        .when(!is_selected, |el| {
            el.opacity(0.)
                .group_hover(LIST_ROW_GROUP, |s| s.opacity(1.))
                .in_focus(|s| s.opacity(1.))
        })
}

/// The name of a list row, in the UI font.
pub(crate) fn list_name(text: impl Into<SharedString>) -> Div {
    div()
        .flex_shrink(1.)
        .min_w(rems_from_px(80.))
        .max_w(rems_from_px(220.))
        .truncate()
        .text_size(rems_from_px(13.))
        .text_color(flint_theme::text())
        .child(text.into())
}

/// Technical data of a list row: a key type, an address, a command.
pub(crate) fn list_mono(text: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_family(flint_theme::mono_font())
        .text_size(rems_from_px(12.))
        .text_color(flint_theme::text_dim())
        .child(text.into())
}

/// The meta at the end of a list row.
pub(crate) fn list_meta(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(rems_from_px(12.))
        .text_color(flint_theme::text_dim())
        .child(text.into())
}

/// A list with nothing in it: one muted line where its first row would be.
pub(crate) fn list_empty(text: impl Into<SharedString>) -> Div {
    h_flex()
        .min_h(rems_from_px(ROW_HEIGHT))
        .text_size(rems_from_px(13.))
        .text_color(flint_theme::muted_gray())
        .child(text.into())
}

/// A place with nothing in it yet: what it is for, and the buttons that fill it, the
/// primary one first.
pub(crate) fn empty_state(
    icon: Icon,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    buttons: Vec<AnyElement>,
) -> Div {
    let tile = div()
        .size(rems_from_px(40.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(flint_theme::control_radius() + 2.))
        .border_1()
        .border_color(control_edge())
        .bg(flint_theme::element())
        .child(
            icon.size(rems_from_px(18.))
                .text_color(flint_theme::muted_gray()),
        );
    placeholder(tile, title, text.into(), buttons)
}

/// The shape of [`empty_state`] with a tile of the caller's own.
pub(crate) fn placeholder(
    tile: impl IntoElement,
    title: impl Into<SharedString>,
    text: impl IntoElement,
    buttons: Vec<AnyElement>,
) -> Div {
    v_flex()
        .w_full()
        .py(rems_from_px(32.))
        .items_center()
        .text_center()
        .child(tile)
        .child(
            div()
                .mt(rems_from_px(12.))
                .text_size(rems_from_px(15.))
                .line_height(rems_from_px(20.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(flint_theme::text())
                .child(title.into()),
        )
        .child(
            div()
                .mt(rems_from_px(4.))
                .max_w(rems_from_px(400.))
                .text_size(rems_from_px(13.))
                .line_height(rems_from_px(18.))
                .text_color(flint_theme::muted_gray())
                .child(text),
        )
        .when(!buttons.is_empty(), |el| {
            el.child(
                h_flex()
                    .mt(rems_from_px(16.))
                    .gap(rems_from_px(8.))
                    .flex_wrap()
                    .justify_center()
                    .children(buttons),
            )
        })
}

/// The single primary action of a surface.
pub(crate) fn primary_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .small()
        .primary()
        .h(button_height())
        .px(rems_from_px(11.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(label.into())
}

/// The action of a dialog or a form that removes or ends something.
pub(crate) fn danger_action(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .small()
        .danger()
        .h(button_height())
        .px(rems_from_px(11.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(label.into())
}

/// A dialog's title, level with gpui-component's close button.
pub(crate) fn dialog_title(title: impl Into<SharedString>) -> Div {
    h_flex()
        .min_h(rems_from_px(28.))
        .pr(rems_from_px(28.))
        .items_center()
        .text_size(rems_from_px(15.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(flint_theme::text())
        .child(title.into())
}

/// A dialog's footer, a group at the right end: the quiet way out, then the action. The
/// first may be empty.
pub(crate) fn dialog_footer(start: impl IntoElement, end: impl IntoElement) -> Div {
    h_flex()
        .w_full()
        .pt(rems_from_px(8.))
        .gap(rems_from_px(8.))
        .items_center()
        .justify_end()
        // Some languages need two rows.
        .flex_wrap()
        .child(start)
        .child(end)
}

/// A quiet status line: progress, a result, a problem.
pub(crate) fn status_line(text: impl Into<SharedString>, color: gpui::Hsla) -> Div {
    div()
        .text_size(rems_from_px(12.))
        .line_height(rems_from_px(16.))
        .text_color(color)
        .child(text.into())
}

/// The trigger of a dropdown: the current choice and a chevron.
pub(crate) fn dropdown_trigger(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .focusable()
        .tab_stop(true)
        .flex_none()
        .h(button_height())
        .max_w(rems_from_px(FONT_MENU_WIDTH))
        // The chevron ends the row; only the hover fill reaches past it.
        .relative()
        .left(rems_from_px(6.))
        .pl(rems_from_px(8.))
        .pr(rems_from_px(5.))
        .gap(rems_from_px(7.))
        .items_center()
        .rounded(rems_from_px(flint_theme::control_radius()))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|s| s.border_color(flint_theme::focus_ring()))
        .cursor_pointer()
        .hover(|s| s.bg(flint_theme::element_hover()))
        .text_size(rems_from_px(13.))
        .text_color(flint_theme::text())
        .child(div().min_w_0().truncate().child(label.into()))
        .child(
            Icon::new(IconName::ChevronDown)
                .size(rems_from_px(13.))
                .text_color(flint_theme::text_dim()),
        )
}

/// Hundreds of families: a searchable list that only draws the rows in view. The library
/// opens it at the left edge of its select, so an unseen select as wide as the menu lies
/// under the visible trigger, and the menu ends at the row's right edge like the others.
pub(crate) fn font_dropdown(
    select: &ListSelect,
    id: &'static str,
    window: &Window,
    cx: &App,
) -> Div {
    let state = select.state.read(cx);
    let label = state
        .selected_value()
        .and_then(|value| select.items.iter().find(|item| item.value == *value))
        .map(|item| item.label.clone())
        .unwrap_or_default();
    let is_ringed = state.focus_handle(cx).is_focused(window) && window.last_input_was_keyboard();
    let trigger = dropdown_trigger((id, 0usize), label)
        .focusable()
        .tab_stop(false)
        .when(is_ringed, |el| el.border_color(flint_theme::focus_ring()));
    div()
        .relative()
        .w(rems_from_px(FONT_MENU_WIDTH))
        .h(button_height())
        .child(
            Select::new(&select.state)
                .id(id)
                .small()
                .h(button_height())
                .opacity(0.)
                .menu_width(rems_from_px(FONT_MENU_WIDTH))
                .search_placeholder(tr("Search fonts")),
        )
        .child(
            h_flex()
                .absolute()
                .inset_0()
                .child(div().flex_1().h_full().occlude())
                .child(trigger),
        )
}

/// One entry of a dropdown: its label, whether it is the current one, and
/// what picking it does.
pub(crate) struct Choice {
    pub label: SharedString,
    pub is_current: bool,
    pub on_pick: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl Choice {
    pub fn new(
        label: impl Into<SharedString>,
        is_current: bool,
        on_pick: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            is_current,
            on_pick: Rc::new(on_pick),
        }
    }
}

/// A short list in a dropdown menu. The owner keeps which menu is open:
/// `on_open_change(true)` asks to open this one, `false` to close it.
pub(crate) fn dropdown(
    id: impl Into<SharedString>,
    is_open: bool,
    choices: Vec<Choice>,
    on_open_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let on_open_change = Rc::new(on_open_change);
    let label = choices
        .iter()
        .find(|choice| choice.is_current)
        .map(|choice| choice.label.clone())
        .unwrap_or_default();
    let toggle = on_open_change.clone();
    let trigger = dropdown_trigger(ElementId::Name(format!("{id}-trigger").into()), label)
        .on_click(move |_, window, cx| toggle(!is_open, window, cx));
    let item_id: SharedString = format!("{id}-item").into();
    let items: Vec<ContextMenuItem> = choices
        .into_iter()
        .enumerate()
        .map(|(ix, choice)| {
            let close = on_open_change.clone();
            let on_pick = choice.on_pick.clone();
            let item = ContextMenuItem::new(
                ElementId::NamedInteger(item_id.clone(), ix as u64),
                choice.label,
                move |_, window, cx| {
                    close(false, window, cx);
                    on_pick(window, cx);
                },
            );
            if choice.is_current {
                item.icon("icons/check.svg")
            } else {
                item
            }
        })
        .collect();
    let dismiss = on_open_change.clone();
    PopoverMenu::new(ElementId::Name(id), is_open, trigger)
        .anchor(gpui::Anchor::TopRight)
        .items(items)
        .on_dismiss(move |_, window, cx| dismiss(false, window, cx))
}

/// Which dropdown menu of a view is open, at most one at a time.
#[derive(Default)]
pub(crate) struct OpenDropdown {
    id: Option<SharedString>,
    /// The menu an outside click closed last, and when.
    dismissed: Option<(SharedString, std::time::Instant)>,
}

impl OpenDropdown {
    pub fn is_open(&self, id: &str) -> bool {
        self.id.as_deref() == Some(id)
    }

    pub fn set_open(&mut self, id: SharedString, is_opening: bool) {
        // The click that dismissed the menu lands on its trigger next;
        // it must not open the menu again.
        let was_just_dismissed = self
            .dismissed
            .as_ref()
            .is_some_and(|(last, at)| *last == id && at.elapsed().as_millis() < 300);
        if is_opening && was_just_dismissed {
            return;
        }
        if !is_opening && self.id.as_ref() == Some(&id) {
            self.dismissed = Some((id.clone(), std::time::Instant::now()));
        }
        self.id = is_opening.then_some(id);
    }
}

/// A dropdown whose open state the view keeps; `open_mut` finds it there.
pub(crate) fn view_dropdown<V: 'static>(
    id: impl Into<SharedString>,
    choices: Vec<Choice>,
    open: &OpenDropdown,
    open_mut: fn(&mut V) -> &mut OpenDropdown,
    cx: &Context<V>,
) -> AnyElement {
    let id: SharedString = id.into();
    let is_open = open.is_open(&id);
    let view = cx.entity().downgrade();
    let key = id.clone();
    dropdown(id, is_open, choices, move |is_opening, _, cx| {
        view.update(cx, |this, cx| {
            open_mut(this).set_open(key.clone(), is_opening);
            cx.notify();
        })
        .ok();
    })
    .into_any_element()
}

/// An entry of a searchable select: a label, the value it stands for, and
/// the family to draw the label in when it names a font.
#[derive(Clone, PartialEq)]
pub(crate) struct SelectChoice {
    pub label: SharedString,
    pub value: SharedString,
    pub font: Option<SharedString>,
}

impl SearchableListItem for SelectChoice {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .when_some(self.font.clone(), |el, font| el.font_family(font))
            .child(self.label.clone())
    }

    fn value(&self) -> &SharedString {
        &self.value
    }
}

pub(crate) type SelectList = SearchableVec<SelectChoice>;

/// A select whose list can change while it is shown: the items it was last
/// given are kept, so it is only rebuilt when they differ.
pub(crate) struct ListSelect {
    pub state: Entity<SelectState<SelectList>>,
    items: Vec<SelectChoice>,
}

impl ListSelect {
    pub fn new(state: Entity<SelectState<SelectList>>) -> Self {
        Self {
            state,
            items: Vec::new(),
        }
    }

    /// Bring the list and the mark up to date. Only touches the select when
    /// something changed: a needless update would redraw the window again.
    pub fn sync(
        &mut self,
        items: Vec<SelectChoice>,
        current: &SharedString,
        window: &mut Window,
        cx: &mut App,
    ) {
        let is_new_list = items != self.items;
        if is_new_list {
            self.items = items.clone();
            self.state.update(cx, |state, cx| {
                state.set_items(SearchableVec::new(items), window, cx)
            });
        }
        let has_current = self.items.iter().any(|item| &item.value == current);
        let is_moved = has_current && self.state.read(cx).selected_value() != Some(current);
        // A new list moves every index, so the mark is set again even if it
        // names the same value (or cleared, if the list lacks it).
        if is_new_list || is_moved {
            self.state.update(cx, |state, cx| {
                state.set_selected_value(current, window, cx)
            });
        }
    }
}
