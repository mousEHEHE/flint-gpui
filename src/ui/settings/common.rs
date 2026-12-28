use gpui::prelude::*;
use gpui::{canvas, div, App, Context, ElementId, ScrollHandle, SharedString, Window};
use gpui_component::{h_flex, tooltip::Tooltip, ActiveTheme as _, Icon, IconName};

use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::ui::rems_from_px;
use crate::{key, trf, trn};

use super::search;
use super::view::SettingsView;
use super::SettingsSection;
use crate::ui::controls::{self, group, page_title, Choice, TabStop as _};

impl SettingsView {
    /// A dropdown whose open state this view keeps, at most one open at a time.
    pub(super) fn dropdown(
        &self,
        id: impl Into<SharedString>,
        choices: Vec<Choice>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        controls::view_dropdown(
            id,
            choices,
            &self.open_dropdown,
            |this| &mut this.open_dropdown,
            cx,
        )
    }

    /// The rarely used rows of a page, folded under one "Advanced" row. While
    /// folded it says how many of them differ from the defaults. `reset_all` ends the page.
    pub(super) fn advanced_group(
        &self,
        section: SettingsSection,
        changed: usize,
        rows: Vec<gpui::AnyElement>,
        reset_all: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let is_open = self.open_advanced.contains(&section);
        let hint = (!is_open && changed > 0)
            .then(|| controls::list_meta(trf!("{changed} changed", changed = changed)));
        let chevron = if is_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let toggle = div()
            .id("advanced-toggle")
            .focusable()
            .tab_stop(true)
            .rounded(rems_from_px(crate::theme::control_radius()))
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(crate::theme::focus_ring()))
            .mx(rems_from_px(-controls::PLATE_OUTSET))
            .px(rems_from_px(controls::PLATE_OUTSET - 1.))
            .my(rems_from_px(controls::PLATE_GAP))
            .cursor_pointer()
            .hover(|s| s.bg(crate::theme::row_hover()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if is_open {
                    this.open_advanced.retain(|open| *open != section);
                } else {
                    this.open_advanced.push(section);
                }
                cx.notify();
            }))
            .child(
                controls::row(
                    tr("Advanced"),
                    None,
                    h_flex()
                        .gap(rems_from_px(8.))
                        .items_center()
                        .children(hint)
                        .child(
                            Icon::new(chevron)
                                .size(rems_from_px(13.))
                                .text_color(crate::theme::muted_gray()),
                        ),
                )
                // The plate's gaps and border are part of the row.
                .min_h(rems_from_px(
                    controls::ROW_HEIGHT - 2. * controls::PLATE_GAP - 2.,
                ))
                .py(rems_from_px(5.)),
            );
        let mut shown = vec![toggle.into_any_element()];
        if is_open {
            shown.extend(rows);
        }
        shown.push(reset_all.into_any_element());
        group("", shown)
    }
}

/// The page frame of the column sections: title, then the content.
pub(super) fn column_page(
    id: &'static str,
    title: &'static str,
    scroll: &ScrollHandle,
    content: impl IntoElement,
) -> gpui::AnyElement {
    controls::page(id, page_title(title), content)
        .track_scroll(scroll)
        .into_any_element()
}

/// `controls::row` that the settings search can scroll to by its label.
pub(super) fn row(
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
) -> gpui::Div {
    let label = label.into();
    findable(label.clone(), controls::row(label, description, control))
}

/// A row whose description needs the whole width of the page, under the label and the control.
pub(super) fn wide_row(
    label: impl IntoElement,
    description: impl Into<SharedString>,
    control: impl IntoElement,
) -> gpui::Div {
    gpui_component::v_flex()
        .pb(rems_from_px(13.))
        .child(controls::labelled_row(label, None, control))
        .child(controls::description_text(description).mt(rems_from_px(-9.)))
}

/// Marks `content` as what the search entry `label` leads to.
pub(super) fn findable(label: impl Into<SharedString>, content: impl IntoElement) -> gpui::Div {
    let label = label.into();
    let highlight = canvas(
        move |bounds, window, cx| search::reveal_found_row(&label, bounds, window, cx),
        |bounds, is_found, window, _| {
            if is_found {
                let radius = rems_from_px(crate::theme::control_radius());
                window.paint_quad(
                    gpui::fill(bounds, crate::theme::row_selected())
                        .corner_radii(radius.to_pixels(window.rem_size())),
                );
            }
        },
    );
    div()
        .relative()
        .child(
            highlight
                .absolute()
                .top(rems_from_px(controls::PLATE_GAP))
                .bottom(rems_from_px(controls::PLATE_GAP))
                .left(rems_from_px(-controls::PLATE_OUTSET))
                .right(rems_from_px(-controls::PLATE_OUTSET)),
        )
        .child(content)
}

/// How an export or import ended, under the row that started it.
pub(super) fn note_line(note: &Option<Result<String, String>>) -> Option<gpui::Div> {
    let (text, color) = match note.as_ref()? {
        Ok(text) => (text, crate::theme::text_dim()),
        Err(text) => (text, crate::theme::red_error()),
    };
    Some(controls::status_line(text.clone(), color).pb(rems_from_px(10.)))
}

/// Whether a preference differs from its default.
pub(super) fn is_modified<T: PartialEq>(cx: &App, field: impl Fn(&Preferences) -> T) -> bool {
    field(cx.global::<Preferences>()) != field(&Preferences::default())
}

/// How many of a page's changes are set.
pub(super) fn count_set(changes: &[bool]) -> usize {
    changes.iter().filter(|is_set| **is_set).count()
}

/// Sets preference fields back to `Preferences::default()`.
pub(super) fn reset_to_default(cx: &mut App, reset: impl FnOnce(&mut Preferences, Preferences)) {
    let default = Preferences::default();
    Preferences::update(cx, |prefs| reset(prefs, default));
}

/// A row's control with a reset button before it. The button shows only
/// while the value differs from the default, so it also marks the row as changed.
pub(super) fn with_reset(
    id: impl Into<ElementId>,
    is_modified: bool,
    on_reset: impl Fn(&mut Window, &mut App) + 'static,
    control: impl IntoElement,
    cx: &App,
) -> gpui::Div {
    let reset = is_modified.then(|| {
        controls::icon_button(id, Icon::empty().path("icons/rotate-cw.svg"), false, cx)
            .tooltip(|window, cx| Tooltip::new(tr("Reset to default")).build(window, cx))
            .on_click(move |_, window, cx| on_reset(window, cx))
    });
    h_flex()
        .gap(rems_from_px(8.))
        .items_center()
        .children(reset)
        .child(control)
}

pub(super) fn field_label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(rems_from_px(12.))
        .text_color(crate::theme::muted_gray())
        .child(text)
}

/// "just now", "yesterday" or "Mar 5, 2026", to go after "added".
pub(super) fn fmt_relative(timestamp: u64) -> String {
    let now = crate::ui::sidebar::unix_now();
    format_age_at(
        timestamp as i64,
        now,
        crate::ui::file_pane::local_offset_secs,
    )
}

const MONTHS: [&str; 12] = [
    key!("Jan"),
    key!("Feb"),
    key!("Mar"),
    key!("Apr"),
    key!("May"),
    key!("Jun"),
    key!("Jul"),
    key!("Aug"),
    key!("Sep"),
    key!("Oct"),
    key!("Nov"),
    key!("Dec"),
];

/// Days count in local calendar days, so "yesterday" means the date before today.
fn format_age_at(timestamp: i64, now: i64, offset_secs: impl Fn(i64) -> i64) -> String {
    if now < timestamp {
        return tr("just now").to_string();
    }

    let local_day = |ts: i64| (ts + offset_secs(ts)).div_euclid(86_400);
    let days = local_day(now) - local_day(timestamp);

    if days == 0 {
        tr("today").to_string()
    } else if days == 1 {
        tr("yesterday").to_string()
    } else if days < 7 {
        trn!(days, "{count} day ago", "{count} days ago")
    } else {
        let (y, m, d) = crate::ui::file_pane::unix_to_ymd(timestamp + offset_secs(timestamp));
        let month = MONTHS.get(m.saturating_sub(1) as usize).copied();
        trf!(
            "{month} {day}, {year}",
            month = month.map_or("?", tr),
            day = d,
            year = y
        )
    }
}

/// A list page's title and the count of what it lists.
pub(super) fn list_title(title: &'static str, count: usize) -> gpui::Div {
    h_flex()
        .gap(rems_from_px(10.))
        .items_center()
        .child(page_title(title))
        .child(count_chip(count))
}

/// Plain "N" count shown next to a page title.
fn count_chip(n: usize) -> impl IntoElement {
    div()
        .text_size(rems_from_px(13.))
        .text_color(crate::theme::text_dim())
        .child(n.to_string())
}

/// Compact "Back" button used in detail headers.
pub(crate) fn back_button<F>(
    id: impl Into<gpui::ElementId>,
    on_click: F,
    cx: &App,
) -> impl IntoElement
where
    F: Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
{
    let theme = cx.theme();
    let muted = crate::theme::muted_gray();
    let fg = theme.foreground;
    let hover_bg = crate::theme::field();
    h_flex()
        .id(id)
        .tab_stop_ring()
        .flex_none()
        .h(controls::button_height())
        // The arrow, not the edge of the hover fill, stands at the page's edge.
        .relative()
        .left(rems_from_px(-8.))
        .px(rems_from_px(8.))
        .gap(rems_from_px(6.))
        .items_center()
        .rounded(rems_from_px(6.))
        .text_size(rems_from_px(13.))
        .text_color(muted)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(fg))
        .active(move |s| s.bg(crate::theme::element_active()).text_color(fg))
        .on_click(on_click)
        .child(Icon::new(IconName::ArrowLeft).size(rems_from_px(14.)))
        .child(tr("Back"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_counts_local_calendar_days() {
        // 2024-03-01 00:30 UTC.
        let now = 1_709_253_000;
        let utc = |_| 0;
        assert_eq!(format_age_at(now - 3_600, now, utc), "yesterday");
        assert_eq!(format_age_at(now - 600, now, utc), "today");
        // Three hours ahead of UTC, both times fall on 1 March.
        assert_eq!(format_age_at(now - 3_600, now, |_| 3 * 3_600), "today");
        assert_eq!(format_age_at(0, now, utc), "Jan 1, 1970");
    }
}
