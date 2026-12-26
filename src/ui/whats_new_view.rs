//! The "What's new" dialog: the highlight and the notes that came with the app.

use gpui::prelude::*;
use gpui::{div, Context, EventEmitter, FontWeight, Pixels, Window};
use gpui_component::v_flex;

use crate::announcement::{self, Announcement};
use crate::i18n::tr;
use crate::release_notes::{self, VersionNotes};
use crate::ui::notes_view::{self, Screen, ScreenState};
use crate::ui::{controls, rems_from_px};
use crate::{trf, version};

pub enum WhatsNewEvent {
    Closed,
}

pub struct WhatsNewView {
    updated_from: Option<String>,
    versions: Vec<VersionNotes>,
    announcement: Option<Announcement>,
    screen: ScreenState,
}

impl EventEmitter<WhatsNewEvent> for WhatsNewView {}

impl WhatsNewView {
    /// Everything since `updated_from`, or this version only.
    pub fn new(updated_from: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // "All changes" is gone after its click, and Esc must still get here.
        cx.on_focus_lost(window, |this, window, cx| {
            this.screen.focus_handle.focus(window, cx);
        })
        .detach();
        Self {
            versions: release_notes::whats_new(updated_from.as_deref()),
            updated_from,
            announcement: announcement::built_in(),
            screen: ScreenState::new(cx),
        }
    }

    pub fn width(&self) -> Pixels {
        notes_view::width(self.announcement.as_ref())
    }
}

impl Render for WhatsNewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = trf!("What's new in {version}", version = version::CURRENT);
        let updated_from = self.updated_from.as_ref();
        let line = updated_from.map(|from| trf!("Updated from {version}", version = from));

        let has_numbers = self.versions.len() > 1;
        let versions = self.versions.iter().map(|notes| {
            v_flex()
                .gap(rems_from_px(12.))
                .when(has_numbers, |el| {
                    el.child(
                        div()
                            .text_size(rems_from_px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(crate::theme::text())
                            .child(notes.version.clone()),
                    )
                })
                .child(notes_view::sections(&notes.sections))
        });
        let notes = v_flex().gap(rems_from_px(28.)).children(versions);

        let close = controls::quiet_button("whats-new-close", tr("Close"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(WhatsNewEvent::Closed)));
        let screen = Screen {
            line: line
                .clone()
                .unwrap_or_else(|| format!("flint {}", version::CURRENT)),
            highlight: self.announcement.as_ref().map(Announcement::highlight),
            header: notes_view::header(title, line, cx),
            notes,
            footer: notes_view::footer().justify_end().child(close),
        };
        self.screen.render(
            screen,
            cx.listener(|this, _, _, cx| {
                this.screen.swap();
                cx.notify();
            }),
            cx.listener(|_, _, _, cx| cx.emit(WhatsNewEvent::Closed)),
            window,
            cx,
        )
    }
}
