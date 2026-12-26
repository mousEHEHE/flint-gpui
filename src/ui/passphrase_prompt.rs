//! Dialog asking for one secret: a private-key passphrase right before
//! connecting, or the password sudo wants for the files as root.
//! The first is shown only when the stored key is encrypted and the vault has
//! no working passphrase for it. Validation happens in app_view (it holds the
//! PEM); wrong answers come back via `set_error`.

use gpui::prelude::*;
use gpui::{div, Context, Entity, EventEmitter, Window};
use gpui_component::{
    input::{InputEvent, InputState},
    v_flex,
};
use zeroize::Zeroizing;

use crate::i18n::tr;
use crate::trf;
use crate::ui::{controls, rems_from_px};

pub enum PassphrasePromptEvent {
    Submitted(Zeroizing<String>),
    Cancelled,
}

pub struct PassphrasePromptView {
    wording: Wording,
    input: Entity<InputState>,
    error: Option<String>,
}

struct Wording {
    title: &'static str,
    explanation: String,
    placeholder: &'static str,
    empty_error: &'static str,
    confirm: &'static str,
}

impl EventEmitter<PassphrasePromptEvent> for PassphrasePromptView {}

impl PassphrasePromptView {
    /// `key_name` is the vault name of the key ("Production key"), `target` the
    /// server the connection is for ("deploy@web.example.com").
    pub fn new(
        key_name: String,
        target: String,
        initial_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let wording = Wording {
            title: tr("Key passphrase"),
            explanation: trf!(
                "The key \"{key_name}\" for {target} is encrypted.",
                key_name = key_name,
                target = target
            ),
            placeholder: tr("Passphrase"),
            empty_error: tr("Enter the passphrase."),
            confirm: tr("Connect"),
        };
        Self::with_wording(wording, initial_error, window, cx)
    }

    pub fn for_sudo(
        target: String,
        initial_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let wording = Wording {
            title: tr("Open as root"),
            explanation: trf!(
                "Sudo on {target} wants a password. It is not saved.",
                target = target
            ),
            placeholder: tr("Password"),
            empty_error: tr("Enter the password."),
            confirm: tr("Open as root"),
        };
        Self::with_wording(wording, initial_error, window, cx)
    }

    fn with_wording(
        wording: Wording,
        initial_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(wording.placeholder)
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(cx);
            }
        })
        .detach();

        Self {
            wording,
            input,
            error: initial_error,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        if value.is_empty() {
            self.error = Some(self.wording.empty_error.to_string());
            cx.notify();
            return;
        }
        cx.emit(PassphrasePromptEvent::Submitted(Zeroizing::new(value)));
    }

    /// Called by app_view when the submitted passphrase doesn't decrypt the key.
    pub fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }
}

impl Render for PassphrasePromptView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel = controls::quiet_button("passphrase-cancel", tr("Cancel")).on_click(
            cx.listener(|_, _, _, cx| {
                cx.emit(PassphrasePromptEvent::Cancelled);
            }),
        );
        let connect = controls::primary_button("passphrase-connect", self.wording.confirm)
            .on_click(cx.listener(|this, _, _, cx| {
                this.submit(cx);
            }));
        v_flex()
            .gap(rems_from_px(10.))
            .child(controls::dialog_title(self.wording.title))
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .text_color(crate::theme::muted_gray())
                    .child(self.wording.explanation.clone()),
            )
            .child(controls::text_field(&self.input).mask_toggle())
            .children(
                self.error
                    .as_ref()
                    .map(|msg| controls::error_text(msg.clone(), cx)),
            )
            .child(
                div()
                    .mt(rems_from_px(4.))
                    .child(controls::dialog_footer(cancel, connect)),
            )
    }
}
