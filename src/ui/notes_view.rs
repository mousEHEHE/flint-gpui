//! The screen that the update and "What's new" dialogs share: the highlight of a version,
//! or the full list of its release notes.

use gpui::prelude::*;
use gpui::{canvas, div, fill, linear_color_stop, linear_gradient, point, px, App, Div};
use gpui::{ClickEvent, FocusHandle, FontWeight, HighlightStyle, KeyBinding, NoAction};
use gpui::{ObjectFit, Pixels};
use gpui::{ScrollHandle, StyledText, Window};
use gpui_component::{dialog::DialogHeader, h_flex, v_flex, Icon, IconName};

use crate::announcement::{Announcement, Highlight};
use crate::i18n::tr;
use crate::release_notes::{Block, Section, Text};
use crate::theme;
use crate::ui::controls::{self, TabStop as _};
use crate::ui::settings::back_button;
use crate::ui::{dialog_max_height, rems_from_px, scaled_px};
use crate::ui::{DIALOG_HIGHLIGHT, DIALOG_NOTES, DIALOG_WIDE};

const KEY_CONTEXT: &str = "NotesScreen";
const PICTURE_WIDTH: f32 = 296.;
const HIGHLIGHT_HEIGHT: f32 = 372.;
const FOOTER_HEIGHT: f32 = 52.;

pub fn init(cx: &mut App) {
    // The dialog closes on Enter before a focused button gets it.
    cx.bind_keys([KeyBinding::new("enter", NoAction {}, Some(KEY_CONTEXT))]);
}

/// What a dialog keeps of its screen between two frames.
pub(crate) struct ScreenState {
    pub focus_handle: FocusHandle,
    scroll: ScrollHandle,
    /// "All changes" was pressed.
    is_full_list: bool,
}

pub(crate) struct Screen<'a> {
    /// The dim line over the headline.
    pub line: String,
    pub highlight: Option<&'a Highlight>,
    /// Over the full list.
    pub header: DialogHeader,
    pub notes: Div,
    pub footer: Div,
}

/// How wide the dialog has to be.
pub(crate) fn width(announcement: Option<&Announcement>) -> Pixels {
    match announcement.map(|announcement| announcement.highlight().picture()) {
        None => DIALOG_NOTES,
        Some(None) => DIALOG_WIDE,
        Some(Some(_)) => DIALOG_HIGHLIGHT,
    }
}

impl ScreenState {
    pub fn new(cx: &App) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            is_full_list: false,
        }
    }

    /// From the highlight to the full list or back.
    pub fn swap(&mut self) {
        self.is_full_list = !self.is_full_list;
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    pub fn render(
        &self,
        screen: Screen,
        on_swap: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        window: &Window,
        cx: &App,
    ) -> Div {
        let room = |rest: f32| dialog_max_height(window) - scaled_px(px(rest), cx);
        let highlight_height = scaled_px(px(HIGHLIGHT_HEIGHT), cx).min(room(FOOTER_HEIGHT + 12.));
        let body = match screen.highlight {
            Some(highlight) if !self.is_full_list => {
                let texts = highlight_texts(screen.line, highlight, on_swap);
                let texts = scrolled(texts, highlight_height, &self.scroll);
                div()
                    .flex()
                    .h(highlight_height)
                    .child(texts.flex_1().min_w_0())
                    .children(
                        highlight
                            .picture()
                            .map(|image| picture(image.clone(), highlight_height)),
                    )
            }
            highlight => {
                // The header and a footer with a long error have to fit under the same limit.
                let list_height = scaled_px(px(380.), cx).min(room(170.));
                v_flex()
                    .p(rems_from_px(16.))
                    .gap(rems_from_px(16.))
                    // The window stays as it is under the pointer.
                    .when(highlight.is_some(), |body| {
                        let back = back_button("notes-back", on_swap, cx);
                        body.h(highlight_height).child(h_flex().child(back))
                    })
                    .child(screen.header)
                    .child(scrolled(screen.notes, list_height, &self.scroll))
            }
        };
        let close = Icon::new(IconName::Close);
        v_flex()
            .relative()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .child(body)
            .child(screen.footer)
            .child(
                controls::icon_button("notes-close", close, false, cx)
                    .absolute()
                    .top(rems_from_px(8.))
                    .right(rems_from_px(8.))
                    .on_click(on_close),
            )
    }
}

/// An empty footer; the caller puts the buttons in.
pub(crate) fn footer() -> Div {
    h_flex()
        .flex_none()
        .min_h(rems_from_px(FOOTER_HEIGHT))
        .py(rems_from_px(11.))
        .pl(rems_from_px(15.))
        .pr(rems_from_px(14.))
        .gap(rems_from_px(8.))
        .border_t_1()
        .border_color(theme::border())
}

fn highlight_texts(
    line: String,
    highlight: &Highlight,
    on_all_changes: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let small = || {
        div()
            .text_size(rems_from_px(12.))
            .line_height(rems_from_px(16.))
            .text_color(theme::text_dim())
    };
    let normal = || {
        div()
            .text_size(rems_from_px(13.))
            .line_height(rems_from_px(19.))
            .text_color(theme::text())
    };
    let has_items = !highlight.items.is_empty();
    let all_changes = normal()
        .id("all-changes")
        .tab_stop_ring()
        .text_color(theme::muted_gray())
        .underline()
        .text_decoration_color(theme::float_border())
        .cursor_pointer()
        .hover(|link| link.text_color(theme::text()))
        .on_click(on_all_changes)
        .child(tr("All changes"));
    v_flex()
        .pt(rems_from_px(20.))
        .pr(rems_from_px(26.))
        .pb(rems_from_px(20.))
        .pl(rems_from_px(22.))
        .child(small().child(line))
        .child(
            div()
                .mt(rems_from_px(14.))
                .text_size(rems_from_px(17.))
                .line_height(rems_from_px(23.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(highlight.title.clone()),
        )
        .child(
            normal()
                .mt(rems_from_px(6.))
                .text_color(theme::muted_gray())
                .child(highlight.text.clone()),
        )
        .when(has_items, |texts| {
            texts.child(
                small()
                    .mt(rems_from_px(24.))
                    .mb(rems_from_px(8.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("Also in this version")),
            )
        })
        .children(
            highlight
                .items
                .iter()
                .map(|item| normal().mb(rems_from_px(7.)).child(item.clone())),
        )
        .child(
            h_flex()
                .mt(rems_from_px(if has_items { 5. } else { 24. }))
                .child(all_changes),
        )
}

fn picture(image: std::sync::Arc<gpui::Image>, height: Pixels) -> Div {
    div()
        .flex_none()
        // The hairline is not part of the picture.
        .w(rems_from_px(PICTURE_WIDTH + 1.))
        // A picture taller than a small window's dialog would cover the footer.
        .h(height)
        .overflow_hidden()
        .border_l_1()
        .border_color(theme::border())
        .child(
            gpui::img(image)
                .w_full()
                .h(height)
                .object_fit(ObjectFit::Cover)
                // Inside the dialog's own border.
                .rounded_tr(rems_from_px(theme::dialog_radius() - 1.)),
        )
}

/// The app's icon, and beside it the title over a quiet line.
pub(crate) fn header(title: String, line: Option<String>, cx: &App) -> DialogHeader {
    DialogHeader::new().child(
        h_flex()
            // Room for the close mark.
            .pr(rems_from_px(28.))
            .gap(rems_from_px(12.))
            .items_center()
            .child(crate::app_icon::picture(
                crate::app_icon::current_path(cx),
                40.,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems_from_px(2.))
                    .child(
                        div()
                            .text_size(rems_from_px(17.))
                            .line_height(rems_from_px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(title),
                    )
                    .children(line.map(|line| {
                        div()
                            .text_size(rems_from_px(12.))
                            .line_height(rems_from_px(16.))
                            .text_color(theme::muted_gray())
                            .child(line)
                    })),
            ),
    )
}

/// `content` in a box that scrolls and fades out at the bottom while more is below.
fn scrolled(content: impl IntoElement, max_height: Pixels, scroll: &ScrollHandle) -> Div {
    let scrolled = scroll.clone();
    // Asked while painting: before that the first frame does not know the content's height.
    let fade = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if scrolled.max_offset().y + scrolled.offset().y > px(1.) {
                let surface = theme::modal_surface();
                let shade = linear_gradient(
                    180.,
                    linear_color_stop(surface.opacity(0.), 0.),
                    linear_color_stop(surface, 1.),
                );
                window.paint_quad(fill(bounds, shade));
            }
        },
    );
    v_flex()
        .relative()
        .min_h_0()
        .child(
            div()
                .id("release-notes")
                .max_h(max_height)
                .overflow_y_scroll()
                .track_scroll(scroll)
                .child(content),
        )
        .child(
            fade.absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .h(rems_from_px(28.)),
        )
}

pub(crate) fn sections(sections: &[Section]) -> Div {
    v_flex()
        .gap(rems_from_px(16.))
        .children(sections.iter().enumerate().map(|(ix, part)| {
            section(part).when(ix > 0, |el| {
                el.pt(rems_from_px(16.))
                    .border_t_1()
                    .border_color(theme::border())
            })
        }))
}

fn section(section: &Section) -> Div {
    let heading = section.heading.clone().map(|heading| {
        div()
            .flex_none()
            .w(rems_from_px(104.))
            .text_size(rems_from_px(12.))
            .line_height(rems_from_px(18.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::muted_gray())
            .child(heading)
    });
    h_flex()
        .items_start()
        .gap(rems_from_px(12.))
        .children(heading)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(rems_from_px(10.))
                .children(section.blocks.iter().map(block)),
        )
}

fn block(block: &Block) -> Div {
    let line = |text: &Text| {
        div()
            .text_size(rems_from_px(13.))
            .line_height(rems_from_px(18.))
            .text_color(theme::text())
            .child(styled(text))
    };
    let (title, text) = match block {
        Block::Paragraph(text) => return line(text),
        Block::Item { title, text } => (title, text),
    };
    let lines = match title {
        None => line(text),
        Some(title) => v_flex()
            .child(line(title).font_weight(FontWeight::MEDIUM))
            .child(
                line(text)
                    .text_size(rems_from_px(13.))
                    .text_color(theme::muted_gray()),
            ),
    };
    let dot = h_flex().flex_none().h(rems_from_px(18.)).child(
        div()
            .size(rems_from_px(4.))
            .rounded_full()
            .bg(theme::text_dim()),
    );
    h_flex()
        .items_start()
        .gap(rems_from_px(8.))
        .child(dot)
        .child(lines.flex_1().min_w_0())
}

fn styled(text: &Text) -> StyledText {
    let mark = HighlightStyle {
        background_color: Some(theme::chrome()),
        ..Default::default()
    };
    let code = text.code.iter().cloned();
    StyledText::new(text.plain.clone())
        .with_highlights(code.clone().map(|range| (range, mark)))
        .with_font_family_overrides(code.map(|range| (range, theme::mono_font())))
}
