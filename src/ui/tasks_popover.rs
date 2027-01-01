//! Tasks popover: the running transfers of a server session and their history.
//!
//! Small pills in the terminal header show the running transfers; clicking one
//! opens a popover that lists them with live progress, and the finished ones
//! with their result. Several transfers can run at once.
//!
//! This is part of `impl ServerSession`, kept out of `server_session.rs` so
//! that file stays about the connection lifecycle.

use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context, Hsla, SharedString};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    progress::ProgressCircle,
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::core_errors::tr_error;
use crate::i18n::{tr, tr_in};
use crate::ssh::TransferOutcome;
use crate::theme;
use crate::ui::controls::TabStop as _;
use crate::ui::file_pane::fmt_size;
use crate::ui::server_session::{ServerSession, TransferTask};
use crate::ui::sftp_browser::TransferKind;
use crate::ui::terminal_tabs::header_button;
use crate::ui::{rems_from_px, scaled_px};
use crate::{key, trf, trn};

const POPOVER_W: f32 = 340.0;
/// A big selection queues thousands of transfers; past this many queued rows
/// only a count is shown.
const QUEUED_ROWS_SHOWN: usize = 50;

/// What the transfers of one run did, for the one toast at its end.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct TransferBatch {
    done: usize,
    failed: usize,
    /// The file and why it failed.
    first_failure: Option<(String, String)>,
    last_name: String,
    /// `None` until the first transfer; `is_mixed` once another kind joins.
    kind: Option<TransferKind>,
    is_mixed: bool,
}

impl TransferBatch {
    pub fn add(&mut self, name: &str, kind: TransferKind, outcome: &TransferOutcome) {
        match outcome {
            TransferOutcome::Canceled => return,
            TransferOutcome::Done { .. } => self.done += 1,
            TransferOutcome::Failed(error) => {
                self.failed += 1;
                self.first_failure
                    .get_or_insert_with(|| (name.to_string(), error.clone()));
            }
        }
        self.last_name = name.to_string();
        match self.kind {
            Some(first) if first != kind => self.is_mixed = true,
            _ => self.kind = Some(kind),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.done + self.failed == 0
    }

    pub fn has_failed(&self) -> bool {
        self.failed > 0
    }

    /// "a.txt: permission denied", "a.txt and 2 more: permission denied".
    fn failure_text(&self) -> String {
        let Some((name, error)) = &self.first_failure else {
            return String::new();
        };
        let names = match self.failed {
            1 => name.clone(),
            failed => trf!("{names} and {rest} more", names = name, rest = failed - 1),
        };
        format!("{names}: {}", tr_error(error))
    }

    /// "Downloaded 3 files", "Upload failed: a.txt: permission denied".
    pub fn message(&self) -> String {
        let error = self.failure_text();
        let (none_done, one_done, many_done) = match (self.kind, self.is_mixed) {
            (Some(TransferKind::Upload), false) => (
                key!("Upload failed: {error}"),
                key!("Uploaded {name}"),
                key!("Uploaded {count} files"),
            ),
            (Some(TransferKind::Download), false) => (
                key!("Download failed: {error}"),
                key!("Downloaded {name}"),
                key!("Downloaded {count} files"),
            ),
            (Some(TransferKind::Copy), false) => (
                key!("Copy failed: {error}"),
                key!("Copied {name}"),
                key!("Copied {count} files"),
            ),
            _ => (
                key!("Transfer failed: {error}"),
                key!("Transferred {name}"),
                key!("Transferred {count} files"),
            ),
        };
        match (self.done, self.failed) {
            (0, _) => trf!(none_done, error = error),
            (1, 0) => trf!(one_done, name = self.last_name),
            (done, 0) => trn!(done, many_done, many_done),
            (done, failed) => trf!(
                "{done} done, {failed} failed: {error}",
                done = done,
                failed = failed,
                error = error
            ),
        }
    }
}

impl ServerSession {
    pub fn toggle_tasks(&mut self, cx: &mut Context<Self>) {
        self.tasks_open = !self.tasks_open;
        // The two popovers share a corner, so only one can be open.
        self.forwards_open = false;
        cx.notify();
    }

    fn close_tasks(&mut self, cx: &mut Context<Self>) {
        self.tasks_open = false;
        cx.notify();
    }

    /// Drop all finished transfers from history. If nothing is still active,
    /// the popover has nothing left to show, so close it too.
    fn clear_finished_tasks(&mut self, cx: &mut Context<Self>) {
        let cleared = std::mem::take(&mut self.transfer_history);
        self.forget_transfers(&cleared, cx);
        if self.transfers.is_empty() {
            self.tasks_open = false;
        }
        cx.notify();
    }

    /// Flag a transfer for cancellation. The worker notices between chunks and
    /// reports back via `TransferFinished`, which moves the row to history.
    fn cancel_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(t) = self.transfers.iter().find(|t| t.id == id) else {
            return;
        };
        t.request_cancel();
        // No worker is left to report the end of a paused one.
        if t.is_paused {
            if let Some(browser) = &self.browser {
                browser.update(cx, |browser, cx| browser.cancel_paused(id, cx));
            }
            self.finish_transfer(id, TransferOutcome::Canceled, cx);
        }
        cx.notify();
    }

    fn pause_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            browser.read(cx).pause_transfer(id);
            cx.notify();
        }
    }

    /// Start a stopped transfer again. Its row goes away: the new run gets a
    /// row of its own.
    fn retry_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(browser) = self.browser.clone() else {
            return;
        };
        // A late click: the connection has just gone.
        if !browser.read(cx).can_retry(id) {
            return;
        }
        self.transfer_history.retain(|t| t.id != id);
        self.transfers.retain(|t| t.id != id);
        browser.update(cx, |browser, cx| browser.retry_transfer(id, cx));
        cx.notify();
    }

    fn toggle_transfer_expand(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self
            .transfers
            .iter_mut()
            .chain(self.transfer_history.iter_mut())
            .find(|t| t.id == id)
        {
            t.expanded = !t.expanded;
            cx.notify();
        }
    }

    /// `is_compact` is for the tab bar: one transfer without its name, and the count
    /// of the rest.
    pub fn render_task_pills(&self, is_compact: bool, cx: &Context<Self>) -> Option<AnyElement> {
        if self.transfers.is_empty() {
            return None;
        }

        let mut pills: Vec<AnyElement> = Vec::new();
        let shown = if is_compact { 1 } else { 3 };
        for transfer in self.transfers.iter().take(shown) {
            pills.push(self.render_transfer_pill(transfer, is_compact, cx));
        }
        let extra = self.transfers.len().saturating_sub(shown);
        if extra > 0 {
            pills.push(self.render_glyph_pill(format!("+{extra}"), cx));
        }

        Some(
            h_flex()
                .gap(rems_from_px(6.))
                .items_center()
                .children(pills)
                .into_any_element(),
        )
    }

    fn render_transfer_pill(
        &self,
        t: &TransferTask,
        is_compact: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let determinate = t.total > 0;
        let accent = theme::status_online();
        let id = t.id as usize;
        let indicator: AnyElement = if t.is_queued {
            queued_mark(rems_from_px(11.))
        } else if t.is_paused {
            paused_mark(rems_from_px(11.))
        } else if determinate {
            ProgressCircle::new(("tr-pill-ring", id))
                .value(t.pct() as f32)
                .color(accent)
                .size(rems_from_px(12.))
                .into_any_element()
        } else {
            Spinner::new()
                .with_size(scaled_px(px(11.), cx))
                .color(accent)
                .into_any_element()
        };
        let value = transfer_value_text(t);

        header_button(("tr-pill", id))
            .gap(rems_from_px(5.))
            .text_color(cx.theme().foreground)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_tasks(cx)))
            .child(indicator)
            .child(direction_icon(t.kind))
            .when(!is_compact, |pill| {
                pill.child(
                    div()
                        .max_w(rems_from_px(96.))
                        .truncate()
                        .text_ellipsis_middle()
                        .child(t.name.clone()),
                )
            })
            .child(
                div()
                    .text_color(crate::theme::muted_gray())
                    .child(SharedString::from(value)),
            )
            .into_any_element()
    }

    fn render_glyph_pill(&self, label: String, cx: &Context<Self>) -> AnyElement {
        header_button(SharedString::from(format!("task-glyph-{label}")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_tasks(cx)))
            .child(SharedString::from(label))
            .into_any_element()
    }

    /// One quiet line under the files while a transfer runs, its progress
    /// drawn along the bottom edge. A click opens the transfers popover.
    pub(crate) fn render_transfer_strip(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let transfer = self
            .transfers
            .iter()
            .find(|t| !t.is_queued && !t.is_paused)
            .or(self.transfers.first())?;
        let id = transfer.id;
        let verb = match transfer.kind {
            _ if transfer.is_paused => tr("Paused"),
            TransferKind::Upload => tr("Uploading"),
            TransferKind::Download => tr("Downloading"),
            TransferKind::Copy => tr("Copying"),
        };
        let pace = live_pace_text(transfer, std::time::Instant::now());
        let others = self.transfers.len() - 1;
        let fraction = if transfer.total > 0 {
            transfer.pct() as f32 / 100.
        } else {
            0.
        };
        let accent = theme::accent();
        let separator = || div().child("\u{b7}");
        Some(
            h_flex()
                .id("transfer-strip")
                .tab_button()
                .relative()
                .h(rems_from_px(24.))
                .flex_none()
                .pl(rems_from_px(20.))
                .pr(rems_from_px(10.))
                .gap(rems_from_px(7.))
                .items_center()
                .border_t(rems_from_px(theme::border_width()))
                .border_color(theme::seam())
                .whitespace_nowrap()
                .text_size(rems_from_px(12.))
                .text_color(theme::text_dim())
                .cursor_pointer()
                .hover(|s| s.bg(theme::row_hover()))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_tasks(cx)))
                .child(direction_icon(transfer.kind).text_color(accent))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(verb),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_middle()
                        .font_family(theme::mono_font())
                        .text_size(rems_from_px(12.))
                        .text_color(crate::theme::muted_gray())
                        .child(transfer.name.clone()),
                )
                .child(separator())
                .child(
                    div()
                        .text_color(cx.theme().foreground)
                        .child(transfer_value_text(transfer)),
                )
                .when_some(pace, |el, pace| el.child(separator()).child(pace))
                .child(div().flex_1())
                .when(others > 0, |el| {
                    el.child(trf!("+{others} more", others = others))
                })
                .child(
                    div()
                        // By transfer: the strip may show another one before the button is let go.
                        .id(("transfer-strip-cancel", id as usize))
                        .tab_button()
                        .size(rems_from_px(24.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(rems_from_px(theme::row_radius()))
                        .hover(|s| s.bg(theme::element_hover()))
                        .tooltip(|window, cx| Tooltip::new(tr("Cancel")).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // The strip under it would open the popover.
                            cx.stop_propagation();
                            this.cancel_transfer(id, cx);
                        }))
                        .child(Icon::empty().path("icons/x.svg").size(rems_from_px(12.))),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .h(rems_from_px(2.))
                        .w(gpui::relative(fraction))
                        .bg(accent),
                )
                .into_any_element(),
        )
    }

    /// "↑ 1.2 MB/s  ↓ 18 KB/s" from the running transfers, `None` while
    /// nothing moves. A copy between servers counts as neither.
    pub(crate) fn transfer_speeds_text(&self) -> Option<String> {
        let now = std::time::Instant::now();
        let (mut up, mut down) = (0, 0);
        let is_moving = |t: &&TransferTask| !t.is_queued && !t.is_paused;
        for transfer in self.transfers.iter().filter(is_moving) {
            let Some(rate) = transfer.rate.bytes_per_sec(now) else {
                continue;
            };
            match transfer.kind {
                TransferKind::Upload => up += rate,
                TransferKind::Download => down += rate,
                TransferKind::Copy => {}
            }
        }
        let parts: Vec<String> = [("\u{2191}", up), ("\u{2193}", down)]
            .into_iter()
            .filter(|(_, rate)| *rate > 0)
            .map(|(arrow, rate)| format!("{arrow} {}", speed_text(rate)))
            .collect();
        (!parts.is_empty()).then(|| parts.join("  "))
    }

    pub fn render_tasks_popover(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.tasks_open {
            return None;
        }
        if self.transfers.is_empty() && self.transfer_history.is_empty() {
            return None;
        }

        let mut body: Vec<AnyElement> = Vec::new();
        let mut queued_seen = 0;
        for transfer in &self.transfers {
            if transfer.is_queued {
                queued_seen += 1;
                if queued_seen > QUEUED_ROWS_SHOWN {
                    continue;
                }
            }
            body.push(self.render_transfer_row(transfer, cx));
        }
        if queued_seen > QUEUED_ROWS_SHOWN {
            body.push(
                div()
                    .px(rems_from_px(8.))
                    .py(rems_from_px(4.))
                    .text_size(rems_from_px(12.))
                    .text_color(theme::text_dim())
                    .child(trf!(
                        "+{count} queued",
                        count = queued_seen - QUEUED_ROWS_SHOWN
                    ))
                    .into_any_element(),
            );
        }
        if !self.transfer_history.is_empty() {
            body.push(self.render_section(tr("Earlier"), true, cx));
            for transfer in &self.transfer_history {
                body.push(self.render_transfer_history_row(transfer, cx));
            }
        }

        let popover = v_flex()
            .occlude()
            .absolute()
            .right(rems_from_px(8.))
            .top(rems_from_px(4.))
            .w(rems_from_px(POPOVER_W))
            .map(crate::ui::float_chrome)
            .overflow_hidden()
            .child(self.render_popover_head(cx))
            .child(
                div()
                    .id("tasks-pop-body")
                    .max_h(rems_from_px(360.))
                    .overflow_y_scroll()
                    .p(rems_from_px(6.))
                    .child(v_flex().gap(rems_from_px(theme::row_gap())).children(body)),
            );

        Some(popover.into_any_element())
    }

    fn render_popover_head(&self, cx: &Context<Self>) -> AnyElement {
        let active = self.transfers.len();

        h_flex()
            .h(rems_from_px(36.))
            .pl(rems_from_px(14.))
            .pr(rems_from_px(6.))
            .items_center()
            .gap(rems_from_px(8.))
            .border_b(rems_from_px(theme::border_width()))
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .font_semibold()
                    .text_color(theme::muted_gray())
                    .child(tr("Tasks")),
            )
            .when(active > 0, |el| {
                el.child(
                    div()
                        .text_size(rems_from_px(12.))
                        .text_color(theme::text_dim())
                        .child(SharedString::from(active.to_string())),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("tasks-close")
                    .ghost()
                    .icon(IconName::Close)
                    .small()
                    .size(rems_from_px(24.))
                    .on_click(cx.listener(|this, _, _, cx| this.close_tasks(cx))),
            )
            .into_any_element()
    }

    fn render_section(
        &self,
        label: &'static str,
        with_clear: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        h_flex()
            .items_center()
            .gap(rems_from_px(8.))
            .px(rems_from_px(8.))
            .pt(rems_from_px(10.))
            .pb(rems_from_px(4.))
            .child(
                div()
                    .text_size(rems_from_px(12.))
                    .font_semibold()
                    .text_color(theme::muted_gray())
                    .child(label),
            )
            .child(div().flex_1())
            .when(with_clear, |el| {
                el.child(
                    div()
                        .id("tasks-clear")
                        .tab_button()
                        .flex_none()
                        .h(rems_from_px(20.))
                        .px(rems_from_px(6.))
                        .flex()
                        .items_center()
                        .rounded(rems_from_px(theme::control_radius()))
                        .text_size(rems_from_px(12.))
                        .text_color(theme::text_dim())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::element_hover()).text_color(theme::text()))
                        .active(|s| s.bg(theme::element_active()))
                        .on_click(cx.listener(|this, _, _, cx| this.clear_finished_tasks(cx)))
                        .child(tr_in("history", "Clear")),
                )
            })
            .into_any_element()
    }

    fn render_transfer_row(&self, t: &TransferTask, cx: &Context<Self>) -> AnyElement {
        let determinate = t.total > 0;
        let accent = theme::status_online();
        let id = t.id;
        let value = transfer_value_text(t);
        let pace = if t.is_queued {
            String::new()
        } else if t.is_paused {
            tr("paused").to_string()
        } else {
            live_pace_text(t, std::time::Instant::now())
                .unwrap_or_else(|| elapsed_compact(t.started.elapsed().as_secs()))
        };

        let indicator: AnyElement = if t.is_queued {
            queued_mark(rems_from_px(13.))
        } else if t.is_paused {
            paused_mark(rems_from_px(13.))
        } else if determinate {
            ProgressCircle::new(("tr-row-ring", id as usize))
                .value(t.pct() as f32)
                .color(accent)
                .size(rems_from_px(15.))
                .into_any_element()
        } else {
            Spinner::new()
                .with_size(scaled_px(px(13.), cx))
                .color(accent)
                .into_any_element()
        };

        let detail = t.expanded.then(|| transfer_detail_panel(t, cx));

        let row = h_flex()
            .h(rems_from_px(32.))
            .px(rems_from_px(8.))
            .gap(rems_from_px(8.))
            .items_center()
            .rounded(rems_from_px(theme::row_radius()))
            .child(expand_chevron(
                ("tr-row-chev", id as usize),
                t.expanded,
                cx.listener(move |this, _, _, cx| this.toggle_transfer_expand(id, cx)),
            ))
            .child(
                div()
                    .w(rems_from_px(15.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(indicator),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(rems_from_px(4.))
                    .items_center()
                    .child(direction_icon(t.kind))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_ellipsis_middle()
                            .text_size(rems_from_px(13.))
                            .text_color(cx.theme().foreground)
                            .child(t.name.clone()),
                    ),
            )
            // No bar here: the ring and the percent already say it, and the
            // speed and time left need the room, or the name is squeezed out.
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(rems_from_px(12.))
                    .text_color(cx.theme().foreground)
                    .child(SharedString::from(value)),
            )
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(rems_from_px(11.))
                    .text_color(theme::text_dim())
                    .child(SharedString::from(pace)),
            )
            .children(self.render_pause_button(t, cx))
            .child(
                div()
                    .id(("tr-stop", id as usize))
                    .tab_button()
                    .w(rems_from_px(20.))
                    .h(rems_from_px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rems_from_px(theme::control_radius()))
                    .text_color(theme::text_dim())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::element_hover()).text_color(theme::run_red()))
                    .active(|s| s.bg(theme::element_active()).text_color(theme::run_red()))
                    .on_click(cx.listener(move |this, _, _, cx| this.cancel_transfer(id, cx)))
                    .child(Icon::new(IconName::Close).size(rems_from_px(12.))),
            );

        v_flex()
            .id(("tr-arow", id as usize))
            .child(row)
            .children(detail)
            .into_any_element()
    }

    /// Pause for a running transfer, Resume for a paused one whose host is connected.
    fn render_pause_button(&self, t: &TransferTask, cx: &Context<Self>) -> Option<AnyElement> {
        let id = t.id;
        let browser = self.browser.as_ref()?.read(cx);
        if t.is_paused {
            return browser
                .can_retry(id)
                .then(|| self.render_start_again(tr("Resume"), id, cx));
        }
        if t.is_queued || !browser.can_pause(id) {
            return None;
        }
        let button = div()
            .id(("tr-pause", id as usize))
            .tab_button()
            .size(rems_from_px(20.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(rems_from_px(theme::control_radius()))
            .text_color(theme::text_dim())
            .cursor_pointer()
            .hover(|s| s.bg(theme::element_hover()).text_color(theme::text()))
            .active(|s| s.bg(theme::element_active()))
            .tooltip(|window, cx| Tooltip::new(tr("Pause")).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.pause_transfer(id, cx)))
            .child(
                Icon::empty()
                    .path("icons/pause.svg")
                    .size(rems_from_px(12.)),
            );
        Some(button.into_any_element())
    }

    /// "Retry" and "Resume" are the same click; the word says whether what has arrived is used.
    fn render_start_again(&self, label: &'static str, id: u64, cx: &Context<Self>) -> AnyElement {
        div()
            .id(("tr-retry", id as usize))
            .tab_button()
            .px(rems_from_px(6.))
            .h(rems_from_px(20.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(rems_from_px(theme::control_radius()))
            .text_size(rems_from_px(12.))
            .text_color(cx.theme().foreground)
            .cursor_pointer()
            .hover(|s| s.bg(theme::element_hover()))
            .active(|s| s.bg(theme::element_active()))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.retry_transfer(id, cx);
            }))
            .child(label)
            .into_any_element()
    }

    fn render_transfer_history_row(&self, t: &TransferTask, cx: &Context<Self>) -> AnyElement {
        let (icon, color, meta) = match &t.outcome {
            Some(TransferOutcome::Done { skipped_links }) => (
                Some(IconName::Check),
                theme::status_online(),
                done_text(t.done, *skipped_links),
            ),
            Some(TransferOutcome::Canceled) => (
                Some(IconName::Close),
                theme::text_dim(),
                tr("canceled").to_string(),
            ),
            // The reason is too long for this cell; the expanded row shows it.
            Some(TransferOutcome::Failed(_)) => (
                Some(IconName::TriangleAlert),
                theme::run_red(),
                tr("failed").to_string(),
            ),
            None => (None, theme::text_dim(), String::new()),
        };
        let when = t
            .finished_at
            .map(|at| trf!("{time} ago", time = elapsed_compact(at.elapsed().as_secs())))
            .unwrap_or_default();
        let id = t.id;
        let expanded = t.expanded;
        let detail = expanded.then(|| transfer_detail_panel(t, cx));
        let retry = self
            .browser
            .as_ref()
            .map(|browser| browser.read(cx))
            .filter(|browser| browser.can_retry(id))
            .map(|browser| {
                let label = match browser.can_resume(id) {
                    true => tr("Resume"),
                    false => tr("Retry"),
                };
                self.render_start_again(label, id, cx)
            });

        let row = h_flex()
            .id(("tr-hrow", id as usize))
            .tab_button()
            .h(rems_from_px(32.))
            .px(rems_from_px(8.))
            .gap(rems_from_px(8.))
            .items_center()
            .rounded(rems_from_px(theme::row_radius()))
            .cursor_pointer()
            .hover(|s| s.bg(theme::row_hover()))
            .active(|s| s.bg(theme::row_selected()))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_transfer_expand(id, cx)))
            .child(chevron_glyph(expanded))
            .child(
                div()
                    .w(rems_from_px(15.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(color)
                    .children(icon.map(|icon| Icon::new(icon).size(rems_from_px(12.)))),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(rems_from_px(4.))
                    .items_center()
                    .child(direction_icon(t.kind))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_ellipsis_middle()
                            .text_size(rems_from_px(13.))
                            .text_color(cx.theme().foreground)
                            .child(t.name.clone()),
                    ),
            )
            .child(
                div()
                    .max_w(rems_from_px(110.))
                    .truncate()
                    .text_size(rems_from_px(12.))
                    .text_color(theme::text_dim())
                    .child(SharedString::from(meta)),
            )
            .child(
                div()
                    .text_size(rems_from_px(11.))
                    .text_color(theme::text_dim())
                    .child(SharedString::from(when)),
            )
            .children(retry);

        v_flex().child(row).children(detail).into_any_element()
    }
}

/// Compact duration: "8s", "1m04s", "2h13m".
fn elapsed_compact(secs: u64) -> String {
    if secs < 60 {
        trf!("{seconds}s", seconds = secs)
    } else if secs < 3600 {
        trf!(
            "{minutes}m{seconds}s",
            minutes = secs / 60,
            seconds = format!("{:02}", secs % 60)
        )
    } else {
        trf!(
            "{hours}h{minutes}m",
            hours = secs / 3600,
            minutes = format!("{:02}", (secs % 3600) / 60)
        )
    }
}

/// Interactive expand/collapse chevron for rows that carry their own buttons
/// (so the whole row isn't a single click target).
fn expand_chevron(
    id: impl Into<gpui::ElementId>,
    expanded: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .tab_button()
        .w(rems_from_px(12.))
        .h(rems_from_px(16.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme::text_dim())
        .cursor_pointer()
        .hover(|s| s.text_color(theme::text()))
        .on_click(move |ev, window, cx| on_click(ev, window, cx))
        .child(chevron_icon(expanded))
}

/// Non-interactive chevron for rows whose whole body already toggles.
fn chevron_glyph(expanded: bool) -> impl IntoElement {
    div()
        .w(rems_from_px(12.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme::text_dim())
        .child(chevron_icon(expanded))
}

fn direction_icon(kind: TransferKind) -> Icon {
    let icon = match kind {
        TransferKind::Upload => IconName::ArrowUp,
        TransferKind::Download => IconName::ArrowDown,
        TransferKind::Copy => IconName::ArrowRight,
    };
    Icon::new(icon)
        .size(rems_from_px(12.))
        .text_color(theme::text_dim())
}

fn chevron_icon(expanded: bool) -> Icon {
    let icon = if expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    Icon::new(icon).size(rems_from_px(10.))
}

/// Expanded detail for a single SFTP transfer: direction, size, %, speed, time.
fn transfer_detail_panel(t: &TransferTask, cx: &Context<ServerSession>) -> impl IntoElement {
    let dim = theme::text_dim();
    let fg = cx.theme().foreground;

    let dur = match t.finished_at {
        Some(end) => end.saturating_duration_since(t.started),
        None => t.started.elapsed(),
    };
    let now = std::time::Instant::now();
    let is_running = t.outcome.is_none() && !t.is_queued && !t.is_paused;
    let secs = dur.as_secs_f64();
    // A running transfer shows what it does now, a finished one its average.
    let speed = if is_running {
        t.rate.bytes_per_sec(now).map(speed_text)
    } else if secs > 0.5 && t.outcome.is_some() {
        Some(speed_text((t.done as f64 / secs) as u64))
    } else {
        None
    };
    let time_left = if is_running {
        seconds_left(t, now)
    } else {
        None
    };
    let error = match &t.outcome {
        Some(TransferOutcome::Failed(error)) => Some(tr_error(error)),
        _ => None,
    };
    let size = if t.total > 0 {
        format!(
            "{} / {} ({}%)",
            fmt_size(t.done),
            fmt_size(t.total),
            t.pct()
        )
    } else {
        fmt_size(t.done)
    };
    let direction = direction_text(t.kind, t.route.as_deref());
    let elapsed = if t.is_queued {
        tr("waiting for a free slot").to_string()
    } else if t.is_paused {
        tr("paused").to_string()
    } else {
        elapsed_compact(dur.as_secs())
    };

    let kv = |label: &'static str, value: String| {
        h_flex()
            .gap(rems_from_px(8.))
            .items_baseline()
            .text_size(rems_from_px(12.))
            .child(
                div()
                    .w(rems_from_px(58.))
                    .flex_none()
                    .text_color(dim)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_ellipsis_middle()
                    .text_color(fg)
                    .child(SharedString::from(value)),
            )
    };

    div()
        .id(("tr-detail", t.id as usize))
        .mx(rems_from_px(2.))
        .mb(rems_from_px(3.))
        .p(rems_from_px(8.))
        .rounded(rems_from_px(theme::row_radius()))
        .bg(theme::sunken())
        .child(
            v_flex()
                .gap(rems_from_px(3.))
                .child(kv(tr_in("transfer", "Direction"), direction))
                .child(kv(tr("Transferred"), size))
                .children(speed.map(|speed| kv(tr("Speed"), speed)))
                .child(kv(tr("Elapsed"), elapsed))
                .children(time_left.map(|secs| kv(tr("Time left"), elapsed_compact(secs))))
                .children(error.map(|error| error_row(error, dim))),
        )
}

/// The full reason a transfer failed. It wraps, unlike the other detail rows:
/// the end of the message is often the part that explains it.
fn error_row(error: String, label_color: Hsla) -> impl IntoElement {
    h_flex()
        .gap(rems_from_px(8.))
        .items_start()
        .text_size(rems_from_px(12.))
        .child(
            div()
                .w(rems_from_px(58.))
                .flex_none()
                .text_color(label_color)
                .child(tr("Error")),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_color(theme::run_red())
                .child(SharedString::from(error)),
        )
}

fn speed_text(bytes_per_sec: u64) -> String {
    trf!("{size}/s", size = fmt_size(bytes_per_sec))
}

/// The direction line of a transfer's detail. A copy names both servers; an
/// upload or a download names the left server when it is the one in use.
fn direction_text(kind: TransferKind, route: Option<&str>) -> String {
    match (kind, route) {
        (TransferKind::Copy, Some(route)) => trf!("Copy {route}", route = route),
        (TransferKind::Copy, None) => tr_in("transfer", "Copy").to_string(),
        (TransferKind::Upload, Some(host)) => trf!("Upload via {host}", host = host),
        (TransferKind::Upload, None) => tr_in("transfer", "Upload").to_string(),
        (TransferKind::Download, Some(host)) => trf!("Download via {host}", host = host),
        (TransferKind::Download, None) => tr_in("transfer", "Download").to_string(),
    }
}

/// Seconds a running transfer still needs, once its size and speed are known.
fn seconds_left(t: &TransferTask, now: std::time::Instant) -> Option<u64> {
    if t.total == 0 {
        return None;
    }
    t.rate.seconds_left(now, t.total.saturating_sub(t.done))
}

/// "11.2 MB/s · 40s left" for a running transfer; only the speed while the
/// time left is unknown, and `None` until there is a speed.
fn live_pace_text(t: &TransferTask, now: std::time::Instant) -> Option<String> {
    let speed = speed_text(t.rate.bytes_per_sec(now)?);
    Some(match seconds_left(t, now) {
        Some(secs) => trf!(
            "{speed} \u{00b7} {time} left",
            speed = speed,
            time = elapsed_compact(secs)
        ),
        None => speed,
    })
}

/// The short figure next to a running transfer: percent, or bytes so far when
/// the size is unknown, or that it still waits for a free slot.
fn transfer_value_text(t: &TransferTask) -> String {
    if t.is_queued {
        return tr("queued").to_string();
    }
    if t.total > 0 {
        return format!("{}%", t.pct());
    }
    fmt_size(t.done)
}

/// Stands where the spinner is for a transfer that has not started: a spinner
/// would say it is busy.
fn queued_mark(size: gpui::Rems) -> AnyElement {
    div()
        .text_size(size)
        .text_color(theme::text_dim())
        .child("\u{2026}")
        .into_any_element()
}

fn paused_mark(size: gpui::Rems) -> AnyElement {
    Icon::empty()
        .path("icons/pause.svg")
        .size(size)
        .text_color(theme::text_dim())
        .into_any_element()
}

/// Meta text of a finished transfer: its size, plus the symlinks a folder
/// transfer left out, so a missing link in the copy is not a silent surprise.
fn done_text(bytes: u64, skipped_links: usize) -> String {
    let size = fmt_size(bytes);
    match skipped_links {
        0 => size,
        n => trn!(
            n,
            "{size} \u{00b7} {count} link skipped",
            "{size} \u{00b7} {count} links skipped",
            size = size
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_says_what_the_run_did() {
        let done = TransferOutcome::Done { skipped_links: 0 };
        let failed = TransferOutcome::Failed("permission denied".into());
        let mut batch = TransferBatch::default();
        assert!(batch.is_empty());
        batch.add("a.txt", TransferKind::Download, &TransferOutcome::Canceled);
        assert!(batch.is_empty());
        batch.add("a.txt", TransferKind::Download, &done);
        assert_eq!(batch.message(), "Downloaded a.txt");
        batch.add("b.txt", TransferKind::Download, &done);
        assert_eq!(batch.message(), "Downloaded 2 files");
        batch.add("c.txt", TransferKind::Download, &failed);
        assert_eq!(
            batch.message(),
            "2 done, 1 failed: c.txt: permission denied"
        );
        assert!(batch.has_failed());

        let mut batch = TransferBatch::default();
        batch.add("a.txt", TransferKind::Upload, &failed);
        assert_eq!(batch.message(), "Upload failed: a.txt: permission denied");
        batch.add("z.txt", TransferKind::Upload, &failed);
        assert_eq!(
            batch.message(),
            "Upload failed: a.txt and 1 more: permission denied"
        );
        batch.add("b.txt", TransferKind::Copy, &done);
        assert!(batch.message().starts_with("1 done"));
    }

    #[test]
    fn direction_text_names_both_servers_of_a_copy() {
        assert_eq!(direction_text(TransferKind::Upload, None), "Upload");
        assert_eq!(direction_text(TransferKind::Download, None), "Download");
        assert_eq!(direction_text(TransferKind::Copy, None), "Copy");
        assert_eq!(
            direction_text(TransferKind::Copy, Some("from web-02 to web-01")),
            "Copy from web-02 to web-01"
        );
    }

    #[test]
    fn direction_text_names_the_left_server_of_an_upload_or_download() {
        assert_eq!(
            direction_text(TransferKind::Upload, Some("web-02")),
            "Upload via web-02"
        );
        assert_eq!(
            direction_text(TransferKind::Download, Some("web-02")),
            "Download via web-02"
        );
    }

    #[test]
    fn done_text_mentions_skipped_links_only_when_there_are_some() {
        assert_eq!(done_text(0, 0), fmt_size(0));
        assert!(done_text(10, 1).ends_with("1 link skipped"));
        assert!(done_text(10, 3).ends_with("3 links skipped"));
    }
}
