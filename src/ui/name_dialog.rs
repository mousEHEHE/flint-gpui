//! A small dialog that asks for one name.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, Entity, SharedString, Window};
use gpui_component::{
    input::{InputEvent, InputState},
    v_flex, WindowExt as _,
};

use crate::i18n::tr;
use crate::ui::{controls, dialog_chrome, rems_from_px, scaled_px, DIALOG_NARROW};

pub struct NameRequest {
    pub title: &'static str,
    pub initial: String,
    pub placeholder: &'static str,
    pub confirm_label: &'static str,
}

/// Saves the typed name, or says why it cannot.
type SaveName = Rc<dyn Fn(&str, &mut Window, &mut App) -> Result<(), String>>;

struct NameDialog {
    title: &'static str,
    confirm_label: &'static str,
    input: Entity<InputState>,
    error: Option<SharedString>,
    save: SaveName,
}

/// The dialog closes once `save` accepts the name; its error is shown there.
pub fn ask(
    request: NameRequest,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut Window, &mut App) -> Result<(), String> + 'static,
) {
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(request.placeholder)
            .default_value(request.initial)
    });
    let view = cx.new(|cx| {
        cx.subscribe(
            &input,
            |this: &mut NameDialog, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.error = None;
                    cx.notify();
                }
            },
        )
        .detach();
        NameDialog {
            title: request.title,
            confirm_label: request.confirm_label,
            input: input.clone(),
            error: None,
            save: Rc::new(save),
        }
    });
    window.open_dialog(cx, move |dialog, _, cx| {
        let submitted = view.clone();
        dialog_chrome(dialog)
            .w(scaled_px(DIALOG_NARROW, cx))
            // Enter in the field ends up here.
            .on_ok(move |_, window, cx| submit(&submitted, window, cx))
            .child(view.clone())
    });
    // After the dialog opened, which takes the focus itself.
    input.update(cx, |input, cx| {
        input.select_all(window, cx);
        input.focus(window, cx);
    });
}

/// Whether the name was saved, so the dialog can close.
fn submit(view: &Entity<NameDialog>, window: &mut Window, cx: &mut App) -> bool {
    let dialog = view.read(cx);
    let name = dialog.input.read(cx).value().trim().to_string();
    let save = dialog.save.clone();
    let result = match name.is_empty() {
        true => Err(tr("Enter a name.").to_string()),
        false => save(&name, window, cx),
    };
    let Err(error) = result else {
        return true;
    };
    view.update(cx, |dialog, cx| {
        dialog.error = Some(error.into());
        cx.notify();
    });
    false
}

impl Render for NameDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let cancel = controls::quiet_button("name-cancel", tr("Cancel"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        let confirm = controls::primary_button("name-save", self.confirm_label).on_click(
            move |_, window, cx| {
                if submit(&view, window, cx) {
                    window.close_dialog(cx);
                }
            },
        );
        v_flex()
            .gap(rems_from_px(10.))
            .child(controls::dialog_title(self.title))
            .child(controls::text_field(&self.input))
            .children(
                self.error
                    .clone()
                    .map(|error| controls::error_text(error, cx)),
            )
            .child(controls::dialog_footer(cancel, confirm))
    }
}
