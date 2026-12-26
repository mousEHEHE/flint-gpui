//! The "Check for updates?" question, put once on an OS with builds until
//! the user answers it. Closing it without an answer leaves it for the next
//! start.

use gpui::prelude::*;
use gpui::{div, Context, EventEmitter, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    v_flex, Sizable as _,
};

use crate::i18n::tr;
use crate::preferences::UpdateChecks;
use crate::ui::update_service::UpdateService;
use crate::ui::{controls, rems_from_px};

pub enum UpdateConsentEvent {
    Answered,
}

pub struct UpdateConsentView;

impl EventEmitter<UpdateConsentEvent> for UpdateConsentView {}

impl UpdateConsentView {
    fn answer_button(
        id: &'static str,
        label: &'static str,
        answer: UpdateChecks,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .small()
            .h(controls::button_height())
            .child(label)
            .on_click(cx.listener(move |_, _, _, cx| {
                UpdateService::global(cx)
                    .update(cx, |service, cx| service.set_update_checks(answer, cx));
                cx.emit(UpdateConsentEvent::Answered);
            }))
    }
}

impl Render for UpdateConsentView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap(rems_from_px(10.))
            .child(controls::dialog_title(tr("Check for updates?")))
            .child(
                div()
                    .text_size(rems_from_px(13.))
                    .text_color(crate::theme::text())
                    .child(tr(
                        "flint can check for a new version on start and every 6 hours. \
                         It sends only your OS name.",
                    )),
            )
            .child(controls::description_text(tr(
                "Change it later in Settings, About.",
            )))
            .child(
                div().mt(rems_from_px(4.)).child(controls::dialog_footer(
                    Self::answer_button(
                        "update-consent-manual",
                        tr("Don't check"),
                        UpdateChecks::Manual,
                        cx,
                    ),
                    Self::answer_button(
                        "update-consent-on-start",
                        tr("Check automatically"),
                        UpdateChecks::OnStart,
                        cx,
                    )
                    .primary(),
                )),
            )
    }
}
