//! A yes-or-no question before an action that loses work.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{div, App, Context, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Sizable as _, WindowExt as _,
};

use crate::i18n::tr;
use crate::trf;
use crate::ui::{controls, dialog_chrome, rems_from_px, scaled_px, DIALOG_WIDE};

pub struct Question {
    pub title: SharedString,
    pub message: SharedString,
    /// Shown under the message in the terminal font, for text the user sends.
    pub preview: Option<SharedString>,
    pub confirm_label: SharedString,
    pub is_danger: bool,
}

/// Run `action`, after a question when it would drop unsaved changes.
pub fn ask_to_discard<V: 'static>(
    view: &mut V,
    has_changes: bool,
    message: &'static str,
    window: &mut Window,
    cx: &mut Context<V>,
    action: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) {
    if !has_changes {
        action(view, window, cx);
        return;
    }
    let question = Question {
        title: tr("Discard changes?").into(),
        message: message.into(),
        preview: None,
        confirm_label: tr("Discard").into(),
        is_danger: true,
    };
    let this = cx.weak_entity();
    ask(question, window, cx, move |window, cx| {
        this.update(cx, |view, cx| action(view, window, cx)).ok();
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsavedAnswer {
    Save,
    Discard,
}

/// Ask what to do with the unsaved text of the file `name`. Cancel, Escape and
/// a click outside answer nothing.
pub fn ask_to_save(
    name: &str,
    window: &mut Window,
    cx: &mut App,
    on_answer: impl Fn(UnsavedAnswer, &mut Window, &mut App) + 'static,
) {
    let on_answer = Rc::new(on_answer);
    let message: SharedString = trf!("{name} has changes that are not saved.", name = name).into();
    window.open_dialog(cx, move |dialog, _, cx| {
        let (on_save, on_discard) = (on_answer.clone(), on_answer.clone());
        let save =
            controls::primary_button("unsaved-save", tr("Save")).on_click(move |_, window, cx| {
                window.close_dialog(cx);
                on_save(UnsavedAnswer::Save, window, cx);
            });
        let discard = controls::quiet_button("unsaved-discard", tr("Don\u{2019}t save")).on_click(
            move |_, window, cx| {
                window.close_dialog(cx);
                on_discard(UnsavedAnswer::Discard, window, cx);
            },
        );
        let cancel = controls::quiet_button("unsaved-cancel", tr("Cancel"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        dialog_chrome(dialog).w(scaled_px(DIALOG_WIDE, cx)).child(
            v_flex()
                .gap(rems_from_px(10.))
                .child(controls::dialog_title(tr("Save changes?")))
                .child(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(crate::theme::text())
                        .child(message.clone()),
                )
                .child(div().mt(rems_from_px(4.)).child(controls::dialog_footer(
                    cancel,
                    h_flex().gap(rems_from_px(8.)).child(discard).child(save),
                ))),
        )
    });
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
        let cancel = controls::quiet_button("confirm-cancel", tr("Cancel"))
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
