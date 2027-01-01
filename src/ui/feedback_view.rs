//! The "write to the developer" dialog: a bug, an idea or anything else,
//! sent to the sync server under the signed-in account.

use gpui::prelude::*;
use gpui::{div, Context, Entity, EventEmitter, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Enter, Textarea, TextareaState},
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};

use crate::account::api::FeedbackKind;
use crate::account::{Api, ApiError};
use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::theme;
use crate::trf;
use crate::ui::VaultState;
use crate::ui::{controls, rems_from_px};

/// The server takes at most this many characters.
const MAX_MESSAGE_CHARS: usize = 4000;

pub enum FeedbackEvent {
    Closed,
    SignInRequested,
}

enum Status {
    Writing,
    Sending,
    Sent,
    Failed(String),
}

pub struct FeedbackView {
    vault_state: Entity<VaultState>,
    message: Entity<TextareaState>,
    kind: FeedbackKind,
    status: Status,
}

impl EventEmitter<FeedbackEvent> for FeedbackView {}

impl FeedbackView {
    pub fn new(
        vault_state: Entity<VaultState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(8)
                .placeholder(placeholder(FeedbackKind::Bug))
        });
        message.update(cx, |state, cx| state.focus(window, cx));
        Self {
            vault_state,
            message,
            kind: FeedbackKind::Bug,
            status: Status::Writing,
        }
    }

    /// The session a message is sent under. `None` when the vault is not
    /// signed in to sync: a message has to come from an account.
    fn session_token(&self, cx: &Context<Self>) -> Option<String> {
        self.vault_state
            .read(cx)
            .manager()?
            .sync_state()?
            .session_token
            .clone()
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if matches!(self.status, Status::Sending | Status::Sent) {
            return;
        }
        let Some(token) = self.session_token(cx) else {
            return;
        };
        let text = self.message.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.status = Status::Failed(tr("Write a message first.").into());
            cx.notify();
            return;
        }
        if text.chars().count() > MAX_MESSAGE_CHARS {
            self.status = Status::Failed(trf!(
                "The message is too long. Keep it under {MAX_MESSAGE_CHARS} characters.",
                MAX_MESSAGE_CHARS = MAX_MESSAGE_CHARS
            ));
            cx.notify();
            return;
        }
        self.status = Status::Sending;
        cx.notify();

        let kind = self.kind;
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.try_send(Api::shared().send_feedback(&token, kind, &text));
        });
        cx.spawn(async move |this, cx| {
            let Ok(sent) = rx.recv().await else { return };
            this.update(cx, |this, cx| {
                this.status = match sent {
                    Ok(()) => {
                        tracing::info!("feedback sent");
                        Status::Sent
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "feedback was not sent");
                        Status::Failed(send_problem(&e))
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Bug, Idea or Other as one segmented control.
fn kind_switch(selected: FeedbackKind, cx: &mut Context<FeedbackView>) -> impl IntoElement {
    let view = cx.entity();
    controls::segmented(
        "feedback-kind",
        vec![
            (FeedbackKind::Bug, tr("Bug").into()),
            (FeedbackKind::Idea, tr("Idea").into()),
            (FeedbackKind::Other, tr("Other").into()),
        ],
        Some(selected),
        move |kind, window, cx| {
            view.update(cx, |this, cx| {
                this.kind = kind;
                this.message.update(cx, |state, cx| {
                    state.set_placeholder(placeholder(kind), window, cx);
                    state.focus(window, cx);
                });
                cx.notify();
            });
        },
    )
    .h(controls::field_height())
}

/// What to write differs by kind, so the empty field asks for the right thing.
fn placeholder(kind: FeedbackKind) -> &'static str {
    match kind {
        FeedbackKind::Bug => tr("What happened, and what did you expect instead?"),
        FeedbackKind::Idea => tr("What would you like flint to do?"),
        FeedbackKind::Other => tr("What is on your mind?"),
    }
}

fn send_problem(error: &ApiError) -> String {
    match error.code() {
        Some("rate_limited") => tr("That is a lot of messages. Try again in an hour.").into(),
        Some("unauthorized") => {
            tr("This device was signed out of sync. Sign in again under Settings, Sync.").into()
        }
        _ => trf!("The message was not sent: {error}", error = tr_error(error)),
    }
}

impl Render for FeedbackView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, success) = (theme.danger, theme.success);
        let close = |label: &'static str, cx: &mut Context<Self>| {
            controls::quiet_button("feedback-close", label)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(FeedbackEvent::Closed)))
        };

        let body = v_flex()
            .gap(rems_from_px(12.))
            // Plain Enter is a new line here, so sending gets the modified one.
            .capture_action(cx.listener(|this, action: &Enter, _, cx| {
                if action.secondary {
                    this.send(cx);
                    cx.stop_propagation();
                }
            }))
            .child(controls::dialog_title(tr("Write to the developer")));

        if self.session_token(cx).is_none() {
            let sign_in = controls::primary_button("feedback-sign-in", tr("Sign in"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(FeedbackEvent::SignInRequested)));
            return body
                .child(controls::status_line(
                    tr("Messages are sent from your sync account. Sign in under Settings, Sync first."),
                    theme::muted_gray(),
                ))
                .child(controls::dialog_footer(close(tr("Close"), cx), sign_in));
        }
        if matches!(self.status, Status::Sent) {
            return body
                .child(controls::status_line(tr("Sent. Thank you."), success))
                .child(controls::dialog_footer(div(), close(tr("Close"), cx)));
        }

        let is_sending = matches!(self.status, Status::Sending);

        let note = match &self.status {
            Status::Failed(problem) => controls::status_line(problem.clone(), danger),
            _ => controls::description_text(tr(
                "Sent with your GitHub login, the app version and your OS.",
            )),
        };
        let send_keys = if cfg!(target_os = "macos") {
            "\u{2318}\u{21b5}"
        } else {
            "Ctrl+\u{21b5}"
        };

        body.child(h_flex().child(kind_switch(self.kind, cx)))
            .child(
                v_flex()
                    .gap(rems_from_px(6.))
                    .child(
                        Textarea::new(&self.message)
                            .h(rems_from_px(160.))
                            .bg(theme::input_fill()),
                    )
                    .child(note),
            )
            .child(controls::dialog_footer(
                close(tr("Cancel"), cx).disabled(is_sending),
                Button::new("feedback-send")
                    .small()
                    .primary()
                    .h(controls::button_height())
                    .child(
                        h_flex()
                            .gap(rems_from_px(6.))
                            .child(tr("Send"))
                            .child(div().opacity(0.6).child(send_keys)),
                    )
                    .loading(is_sending)
                    .disabled(is_sending)
                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
            ))
    }
}
