//! The "write to the developer" dialog: a bug, an idea or anything else,
//! sent to the sync server under the signed-in account.

use gpui::prelude::*;
use gpui::{div, Context, Entity, EventEmitter, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    dialog::DialogHeader,
    h_flex,
    input::{Enter, Textarea, TextareaState},
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};

use crate::account::api::FeedbackKind;
use crate::account::{Api, ApiError};
use crate::theme;
use crate::ui::rems_from_px;
use crate::ui::VaultState;

/// The server takes at most this many characters.
const MAX_MESSAGE_CHARS: usize = 4000;

pub enum FeedbackEvent {
    Closed,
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
            self.status = Status::Failed("Write a message first.".into());
            cx.notify();
            return;
        }
        if text.chars().count() > MAX_MESSAGE_CHARS {
            self.status = Status::Failed(format!(
                "The message is too long. Keep it under {MAX_MESSAGE_CHARS} characters."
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

/// Bug, Idea or Other as one segmented control, like the layout switch in
/// the session header.
fn kind_switch(selected: FeedbackKind, cx: &mut Context<FeedbackView>) -> impl IntoElement {
    let fg = cx.theme().foreground;
    let kinds = [
        (FeedbackKind::Bug, "Bug"),
        (FeedbackKind::Idea, "Idea"),
        (FeedbackKind::Other, "Other"),
    ];
    h_flex()
        .flex_none()
        .p(rems_from_px(2.))
        .gap(rems_from_px(2.))
        .rounded(rems_from_px(7.))
        .bg(theme::field())
        .children(kinds.into_iter().map(|(kind, label)| {
            let is_selected = selected == kind;
            div()
                .id(SharedString::from(format!("feedback-kind-{label}")))
                // A tab stop: Enter or Space on it picks it, as the buttons
                // this replaced did.
                .focusable()
                .tab_stop(true)
                .h(rems_from_px(24.))
                .px(rems_from_px(10.))
                .flex()
                .items_center()
                .rounded(rems_from_px(5.))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.border_color(theme::accent()))
                .text_size(rems_from_px(12.5))
                .cursor_pointer()
                .when(is_selected, |el| el.bg(theme::element()).text_color(fg))
                .when(!is_selected, |el| {
                    el.text_color(theme::text_dim())
                        .hover(move |s| s.text_color(fg))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.kind = kind;
                    this.message.update(cx, |state, cx| {
                        state.set_placeholder(placeholder(kind), window, cx);
                        state.focus(window, cx);
                    });
                    cx.notify();
                }))
        }))
}

/// What to write differs by kind, so the empty field asks for the right thing.
fn placeholder(kind: FeedbackKind) -> &'static str {
    match kind {
        FeedbackKind::Bug => "What happened, and what did you expect instead?",
        FeedbackKind::Idea => "What would you like flint to do?",
        FeedbackKind::Other => "What is on your mind?",
    }
}

fn send_problem(error: &ApiError) -> String {
    match error.code() {
        Some("rate_limited") => "That is a lot of messages. Try again in an hour.".into(),
        Some("unauthorized") => {
            "This device was signed out of sync. Sign in again under Settings, Sync.".into()
        }
        _ => format!("The message was not sent: {error}"),
    }
}

impl Render for FeedbackView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (fg, muted_fg, danger, success) = (
            theme.foreground,
            theme.muted_foreground,
            theme.danger,
            theme.success,
        );
        let close = |label: &'static str, cx: &mut Context<Self>| {
            Button::new("feedback-close")
                .small()
                .ghost()
                .child(label)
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
            .child(
                DialogHeader::new().child(
                    div()
                        .text_size(rems_from_px(15.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Write to the developer"),
                ),
            );

        if self.session_token(cx).is_none() {
            return body
                .child(div().text_size(rems_from_px(13.)).text_color(muted_fg).child(
                    "Messages are sent from your sync account. Sign in under Settings, Sync first.",
                ))
                .child(h_flex().justify_end().child(close("Close", cx)));
        }
        if matches!(self.status, Status::Sent) {
            return body
                .child(
                    div()
                        .text_size(rems_from_px(13.))
                        .text_color(success)
                        .child("Sent. Thank you."),
                )
                .child(h_flex().justify_end().child(close("Close", cx)));
        }

        let is_sending = matches!(self.status, Status::Sending);

        let note = match &self.status {
            Status::Failed(problem) => div().text_color(danger).child(problem.clone()),
            _ => div()
                .text_color(theme::text_dim())
                .child("Sent with your GitHub login, the app version and your OS."),
        };
        let send_keys = if cfg!(target_os = "macos") {
            "\u{2318}\u{21b5}"
        } else {
            "Ctrl+\u{21b5}"
        };

        body.child(h_flex().child(kind_switch(self.kind, cx)))
            .child(Textarea::new(&self.message).h(rems_from_px(160.)))
            .child(
                h_flex()
                    .pt(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .border_t_1()
                    .border_color(theme::border())
                    .child(note.flex_1().min_w_0().text_size(rems_from_px(11.5)))
                    .child(close("Cancel", cx).disabled(is_sending))
                    .child(
                        Button::new("feedback-send")
                            .small()
                            .primary()
                            .child(
                                h_flex()
                                    .gap(rems_from_px(6.))
                                    .child("Send")
                                    .child(div().opacity(0.6).child(send_keys)),
                            )
                            .loading(is_sending)
                            .disabled(is_sending)
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    ),
            )
    }
}
