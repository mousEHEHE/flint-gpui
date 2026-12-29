//! The processes, the busiest or the largest first.

use gpui::prelude::*;
use gpui::{div, AnyElement, ClipboardItem, Context, Div, Pixels, Point, SharedString, Window};
use gpui_component::{h_flex, spinner::Spinner, Sizable as _};

use super::super::{format_bytes, segment, segments};
use super::{filter_note, listed, row_text, Action, ServerTools, Target, ROW_LIMIT};
use crate::host_tools::matches_filter;
use crate::host_tools::processes::{self, Process, ProcessOrder, Signal};
use crate::i18n::{tr, tr_in};
use crate::theme;
use crate::ui::confirm_dialog::Question;
use crate::ui::context_menu::ContextMenuItem;
use crate::ui::{controls, rems_from_px};

impl ServerTools {
    pub(super) fn render_processes(&self, window: &Window, cx: &Context<Self>) -> Vec<AnyElement> {
        let listing = &self.host.processes;
        let filter = self.filter_text(cx);
        let mut found: Vec<&Process> = listing
            .rows
            .iter()
            .filter(|process| {
                let pid = process.id.pid.to_string();
                let fields = [&process.name, &process.user, &pid, &process.command];
                matches_filter(&filter, &fields.map(String::as_str))
            })
            .collect();
        processes::sort(&mut found, self.process_order);
        let shown = found
            .iter()
            .take(ROW_LIMIT)
            .map(|process| self.render_process(process, cx))
            .collect();
        let mut rows: Vec<AnyElement> = listed(shown).into_iter().collect();
        rows.extend(filter_note(found.len(), listing.rows.is_empty()));
        if let Some((Target::Process(id), position)) = &self.menu {
            let process = listing.rows.iter().find(|process| process.id == *id);
            rows.extend(process.map(|it| self.render_process_menu(it, *position, cx)));
        }
        let head = h_flex()
            .gap(rems_from_px(6.))
            .pb(rems_from_px(4.))
            .children(self.render_filter(window, cx))
            .child(self.render_order(cx));
        let mut children = vec![head.into_any_element()];
        children.extend(self.render_listing(listing, tr("No processes to show."), rows, cx));
        children
    }

    fn render_order(&self, cx: &Context<Self>) -> Div {
        let option = |id: &'static str, label: &'static str, order: ProcessOrder| {
            segment(id, label, self.process_order == order, cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.process_order = order;
                    cx.notify();
                },
            ))
        };
        div().flex_none().w(rems_from_px(116.)).child(
            segments()
                .child(option(
                    "server-order-cpu",
                    tr_in("order", "CPU"),
                    ProcessOrder::Cpu,
                ))
                .child(option(
                    "server-order-memory",
                    tr("Memory"),
                    ProcessOrder::Memory,
                )),
        )
    }

    fn render_process(&self, process: &Process, cx: &Context<Self>) -> AnyElement {
        let group: SharedString = format!("process-{}", process.id.pid).into();
        let target = Target::Process(process.id.clone());
        let busy = self.busy_action(&target);
        let details = match busy {
            Some(action) => action.progress().to_string(),
            None => process.details(),
        };
        let memory = format_bytes(process.memory);
        let usage = match process.cpu {
            Some(cpu) => format!("{cpu}% \u{b7} {memory}"),
            None => format!("\u{2014} \u{b7} {memory}"),
        };
        let usage = div()
            .flex_none()
            .ml_auto()
            .text_size(rems_from_px(11.))
            .text_color(theme::text_dim())
            .child(usage);
        let tooltip: SharedString = format!("{}\n{details}", process.name).into();
        let name = process.name.clone();
        let usage = Some(usage.into_any_element());
        let row = self
            .target_row(group.clone(), target.clone(), cx)
            .child(
                row_text(name, usage, details, theme::text_dim(), cx)
                    .id("text")
                    .tooltip(controls::long_tooltip(tooltip)),
            )
            .map(|row| match busy {
                Some(_) => row.child(Spinner::new().small().color(theme::text_dim())),
                None => row.child(self.more_button(target.clone(), group, cx)),
            });
        self.with_failure(row, &target, cx)
    }

    fn render_process_menu(
        &self,
        process: &Process,
        position: Point<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut items = Vec::new();
        let target = Target::Process(process.id.clone());
        if process.can_be_ended() && self.busy_action(&target).is_none() {
            let signal_item = |id, label, signal| {
                self.menu_item(id, label, process, cx, move |this, process, window, cx| {
                    this.ask_for_signal(process, signal, window, cx)
                })
            };
            items.extend([
                signal_item("process-end", tr("Terminate\u{2026}"), Signal::Terminate)
                    .icon("icons/x.svg"),
                signal_item("process-kill", tr("Force stop\u{2026}"), Signal::Kill)
                    .icon("icons/octagon-x.svg")
                    .danger(),
                ContextMenuItem::separator("process-separator"),
            ]);
        }
        items.push(
            self.menu_item(
                "process-pid",
                tr("Copy PID"),
                process,
                cx,
                |_, process, _, cx| {
                    let pid = process.id.pid.to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(pid));
                },
            )
            .icon("icons/copy.svg"),
        );
        if !process.command.is_empty() {
            items.push(
                self.menu_item(
                    "process-command",
                    tr("Copy command"),
                    process,
                    cx,
                    |_, it, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(it.command.clone()));
                    },
                )
                .icon("icons/copy.svg"),
            );
        }
        self.render_menu("server-process-menu", position, items, cx)
    }

    fn ask_for_signal(
        &self,
        process: &Process,
        signal: Signal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = match signal {
            Signal::Terminate => tr("It is asked to end and can still save its work."),
            Signal::Kill => tr("It ends at once and cannot save its work."),
        };
        let is_connection = process.carries_the_connection();
        let warning = if is_connection {
            tr(" You may lose the connection to this host.")
        } else {
            ""
        };
        let question = Question {
            title: signal.question(&process.name).into(),
            message: format!("{message}{warning}").into(),
            preview: Some(signal.command(&process.id).into()),
            confirm_label: signal.label().into(),
            is_danger: is_connection || signal == Signal::Kill,
        };
        let action = Action::Process(process.id.clone(), signal);
        self.confirm_action(question, action, window, cx);
    }
}
