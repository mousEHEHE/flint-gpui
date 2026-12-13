//! A yes-or-no question before an action that loses work.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{div, App, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    v_flex, Sizable as _, WindowExt as _,
};

use crate::ui::{controls, dialog_chrome, rems_from_px, scaled_px, DIALOG_WIDE};

pub struct Question {
    pub title: SharedString,
    pub message: SharedString,
    /// Shown under the message in the terminal font, for text the user sends.
    pub preview: Option<SharedString>,
    pub confirm_label: SharedString,
    pub is_danger: bool,
}

pub fn ask(
    question: Question,
    window: &mut Window,
    cx: &mut App,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_confirm = Rc::new(on_confirm);
    let question = Rc::new(question);
    window.open_dialog(cx, move |dialog, _, cx| {
        let on_confirm = on_confirm.clone();
        let confirm = Button::new("confirm-ok")
            .small()
            .h(controls::button_height())
            .child(question.confirm_label.clone())
            .on_click(move |_, window, cx| {
                window.close_dialog(cx);
                on_confirm(window, cx);
            });
        let confirm = if question.is_danger {
            confirm.danger()
        } else {
            confirm.primary()
        };
        let cancel = controls::quiet_button("confirm-cancel", "Cancel")
            .on_click(|_, window, cx| window.close_dialog(cx));
        dialog_chrome(dialog).w(scaled_px(DIALOG_WIDE, cx)).child(
            v_flex()
                .gap(rems_from_px(10.))
                .child(controls::dialog_title(question.title.clone()))
                .child(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(crate::theme::text())
                        .child(question.message.clone()),
                )
                .when_some(question.preview.clone(), |el, preview| {
                    el.child(
                        div()
                            .px(rems_from_px(10.))
                            .py(rems_from_px(8.))
                            .rounded(rems_from_px(crate::theme::control_radius()))
                            .border_1()
                            .border_color(crate::theme::border())
                            .bg(crate::theme::field())
                            .font_family(crate::theme::mono_font())
                            .text_size(rems_from_px(12.))
                            .text_color(crate::theme::text_editor())
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(preview),
                    )
                })
                .child(
                    div()
                        .mt(rems_from_px(4.))
                        .child(controls::dialog_footer(cancel, confirm)),
                ),
        )
    });
}
