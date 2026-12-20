use gpui::prelude::*;
use gpui::{div, App, Context, ElementId, SharedString, Window};
use gpui_component::{h_flex, tooltip::Tooltip, ActiveTheme as _, Icon, IconName};

use crate::preferences::Preferences;
use crate::ui::rems_from_px;

use super::view::SettingsView;
use crate::ui::controls::{self, page_title, Choice};

impl SettingsView {
    /// A dropdown whose open state this view keeps, at most one open at a time.
    pub(super) fn dropdown(
        &self,
        id: impl Into<SharedString>,
        choices: Vec<Choice>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id: SharedString = id.into();
        let is_open = self.open_dropdown.as_ref() == Some(&id);
        let view = cx.entity().downgrade();
        let key = id.clone();
        controls::dropdown(id, is_open, choices, move |is_opening, _, cx| {
            let key = key.clone();
            view.update(cx, |this, cx| {
                // The click that dismissed the menu lands on its trigger next;
                // it must not open the menu again.
                let was_just_dismissed = this
                    .dropdown_dismissed
                    .as_ref()
                    .is_some_and(|(id, at)| *id == key && at.elapsed().as_millis() < 300);
                if is_opening && was_just_dismissed {
                    return;
                }
                if !is_opening && this.open_dropdown.as_ref() == Some(&key) {
                    this.dropdown_dismissed = Some((key.clone(), std::time::Instant::now()));
                }
                this.open_dropdown = is_opening.then_some(key);
                cx.notify();
            })
            .ok();
        })
    }
}

/// The page frame of the column sections: title, then the content.
pub(super) fn column_page(
    id: &'static str,
    title: &'static str,
    content: impl IntoElement,
) -> gpui::AnyElement {
    controls::page(id, page_title(title), content).into_any_element()
}

/// Whether a preference differs from its default.
pub(super) fn is_modified<T: PartialEq>(cx: &App, field: impl Fn(&Preferences) -> T) -> bool {
    field(cx.global::<Preferences>()) != field(&Preferences::default())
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
            .tooltip(|window, cx| Tooltip::new("Reset to default").build(window, cx))
            .on_click(move |_, window, cx| on_reset(window, cx))
    });
    h_flex()
        .gap(rems_from_px(8.))
        .items_center()
        .children(reset)
        .child(control)
}

pub(super) fn field_label(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(rems_from_px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn format_age(timestamp: u64) -> String {
    let now = crate::ui::sidebar::unix_now();
    format_age_at(
        timestamp as i64,
        now,
        crate::ui::file_pane::local_offset_secs,
    )
}

/// Days count in local calendar days, so "yesterday" means the date before today.
fn format_age_at(timestamp: i64, now: i64, offset_secs: impl Fn(i64) -> i64) -> String {
    if now < timestamp {
        return "added just now".to_string();
    }

    let local_day = |ts: i64| (ts + offset_secs(ts)).div_euclid(86_400);
    let days = local_day(now) - local_day(timestamp);

    if days == 0 {
        "added today".to_string()
    } else if days == 1 {
        "added yesterday".to_string()
    } else if days < 7 {
        format!("added {} days ago", days)
    } else {
        let (y, m, d) = crate::ui::file_pane::unix_to_ymd(timestamp + offset_secs(timestamp));
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ]
        .get(m.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("?");
        format!("added {} {}, {}", month, d, y)
    }
}

/// Like format_age but without the leading "added " prefix.
pub(super) fn fmt_relative(timestamp: u64) -> String {
    let raw = format_age(timestamp);
    raw.strip_prefix("added ")
        .map(|s| s.to_string())
        .unwrap_or(raw)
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
    let muted = theme.muted_foreground;
    let fg = theme.foreground;
    let hover_bg = crate::theme::field();
    h_flex()
        .id(id)
        .flex_none()
        .h(controls::button_height())
        .px(rems_from_px(8.))
        .gap(rems_from_px(6.))
        .items_center()
        .rounded(rems_from_px(6.))
        .text_size(rems_from_px(12.5))
        .text_color(muted)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(fg))
        .active(move |s| s.bg(crate::theme::element_active()).text_color(fg))
        .on_click(on_click)
        .child(Icon::new(IconName::ArrowLeft).size(rems_from_px(14.)))
        .child("Back")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_counts_local_calendar_days() {
        // 2024-03-01 00:30 UTC.
        let now = 1_709_253_000;
        let utc = |_| 0;
        assert_eq!(format_age_at(now - 3_600, now, utc), "added yesterday");
        assert_eq!(format_age_at(now - 600, now, utc), "added today");
        // Three hours ahead of UTC, both times fall on 1 March.
        assert_eq!(
            format_age_at(now - 3_600, now, |_| 3 * 3_600),
            "added today"
        );
        assert_eq!(format_age_at(0, now, utc), "added Jan 1, 1970");
    }
}
