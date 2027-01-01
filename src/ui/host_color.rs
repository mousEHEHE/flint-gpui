//! A host's colour: the mark in the lists and the session header, the line above its
//! terminal, and the swatches of the host form.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{div, px, App, Entity, Hsla, Role, Toggled, Window};
use gpui_component::{h_flex, tooltip::Tooltip};
use uuid::Uuid;

use crate::i18n::{tr, tr_in};
use crate::key;
use crate::theme;
use crate::ui::controls::TabStop as _;
use crate::ui::{rems_from_px, VaultState};
use crate::vault::VaultManager;

/// The position is what the vault stores, so new ones go to the end.
const NAMES: [&str; theme::HOST_COLOR_COUNT] = [
    key!("Red"),
    key!("Orange"),
    key!("Yellow"),
    key!("Green"),
    key!("Teal"),
    key!("Blue"),
    key!("Purple"),
    key!("Pink"),
];

/// `None` for an index this build does not know.
pub(crate) fn name(color: u8) -> Option<&'static str> {
    NAMES.get(usize::from(color)).copied()
}

/// The colour index of every host that has one.
pub(crate) fn all(vault_state: &Entity<VaultState>, cx: &App) -> HashMap<Uuid, u8> {
    let vault = vault_state.read(cx).manager();
    vault.map(VaultManager::entry_colors).unwrap_or_default()
}

/// A short upright bar: the round dots beside a host's name mean its connection.
pub(crate) fn mark(color: Hsla) -> gpui::Div {
    div()
        .flex_none()
        .w(px(3.))
        .h(rems_from_px(14.))
        .rounded_full()
        .bg(color)
}

/// A strip along the left edge of a row, a tab or a card.
pub(crate) fn row_mark(color: Hsla) -> gpui::Div {
    div()
        .absolute()
        .left_0()
        .top(rems_from_px(6.))
        .bottom(rems_from_px(6.))
        .w(px(3.))
        .rounded_r(px(3.))
        .bg(color)
}

/// "None" and the colours. An index this build does not know selects nothing.
pub(crate) fn swatches(
    selected: Option<u8>,
    on_pick: impl Fn(Option<u8>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_pick = Rc::new(on_pick);
    let choices = std::iter::once((None, tr_in("color", "None")))
        .chain((0u8..).zip(NAMES).map(|(ix, name)| (Some(ix), tr(name))));
    h_flex()
        .id("host-color")
        .role(Role::RadioGroup)
        .aria_label(tr("Color"))
        .gap(rems_from_px(4.))
        .items_center()
        .children(choices.enumerate().map(|(position, (value, name))| {
            let on_pick = on_pick.clone();
            let is_selected = selected == value;
            let color = value.and_then(theme::host_color);
            div()
                .id(("host-color", position))
                .role(Role::RadioButton)
                .aria_label(name)
                .aria_toggled(if is_selected {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .size(rems_from_px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(if is_selected {
                    theme::text()
                } else {
                    gpui::transparent_black()
                })
                .tab_stop_ring()
                .cursor_pointer()
                .hover(|s| s.bg(theme::element_hover()))
                .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
                .on_click(move |_, window, cx| on_pick(value, window, cx))
                .child(
                    div()
                        .size(rems_from_px(16.))
                        .rounded_full()
                        .map(|el| match color {
                            Some(color) => el.bg(color),
                            // An empty ring reads as "no colour".
                            None => el.border_2().border_color(theme::text_dim()),
                        }),
                )
        }))
}
