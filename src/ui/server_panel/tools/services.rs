//! The systemd services and their logs.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Hsla, Pixels, Point, SharedString, Window};
use gpui_component::{h_flex, spinner::Spinner, ActiveTheme as _, Sizable as _};

use super::{
    filter_note, group_title, hover_button, listed, row_text, status_dot, Action, ServerTools,
    Target, ROW_LIMIT,
};
use crate::host_tools::matches_filter;
use crate::host_tools::services::{self, Service, ServiceAction, ServiceGroup};
use crate::i18n::tr;
use crate::theme;
use crate::trf;
use crate::ui::confirm_dialog::Question;
use crate::ui::context_menu::ContextMenuItem;
use crate::ui::{controls, rems_from_px};

impl ServerTools {
    pub(super) fn render_services(&self, window: &Window, cx: &Context<Self>) -> Vec<AnyElement> {
        let listing = &self.host.services;
        let filter = self.filter_text(cx);
        let found: Vec<&Service> = listing
            .rows
            .iter()
            .filter(|service| {
                matches_filter(&filter, &[service.name.label(), &service.description])
            })
            .collect();
        let mut rows = Vec::new();
        let shown = &found[..found.len().min(ROW_LIMIT)];
        for services in shown.chunk_by(|a, b| a.group == b.group) {
            rows.push(group_title(services[0].group.label().to_string()).into_any_element());
            let services = services.iter().map(|it| self.render_service(it, cx));
            rows.extend(listed(services.collect()));
        }
        rows.extend(filter_note(found.len(), listing.rows.is_empty()));
        if let Some((Target::Service(name), position)) = &self.menu {
            let service = listing.rows.iter().find(|service| service.name == *name);
            rows.extend(service.map(|it| self.render_service_menu(it, *position, cx)));
        }
        let filter = h_flex().children(self.render_filter(window, cx));
        let mut children = Vec::new();
        children.extend(self.render_log_buttons(cx));
        children.push(filter.into_any_element());
        children.extend(self.render_listing(listing, tr("No services here."), rows, cx));
        children
    }

    fn has_journal(&self) -> bool {
        self.host.programs.is_some_and(|it| it.has_journal)
    }

    fn render_log_buttons(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let button =
            |id: &'static str, label: &'static str, command: &'static str| {
                controls::quiet_button(id, label).on_click(cx.listener(move |this, _, _, cx| {
                    this.open_terminal(command, label.to_string(), cx)
                }))
            };
        let buttons = h_flex()
            .flex_wrap()
            .pb(rems_from_px(6.))
            .gap(rems_from_px(6.))
            .child(button(
                "server-system-log",
                tr("System log"),
                services::SYSTEM_LOG_COMMAND,
            ))
            .child(button(
                "server-errors",
                tr("Errors since boot"),
                services::ERRORS_COMMAND,
            ));
        self.has_journal().then(|| buttons.into_any_element())
    }

    fn render_service(&self, service: &Service, cx: &Context<Self>) -> AnyElement {
        let name = service.name.label().to_string();
        let group: SharedString = format!("service-{name}").into();
        let target = Target::Service(service.name.clone());
        let busy = self.busy_action(&target);
        let details = match busy {
            Some(action) => action.progress().to_string(),
            None => service.details(),
        };
        let boot = match service.starts_at_boot {
            Some(true) => tr("\nStarts at boot"),
            Some(false) => tr("\nDoes not start at boot"),
            None => "",
        };
        let tooltip: SharedString = format!("{name}\n{details}{boot}").into();
        let row = self
            .target_row(group.clone(), target.clone(), cx)
            .child(status_dot(state_color(service, cx)))
            .child(
                row_text(name, None, details, theme::text_dim(), cx)
                    .id("text")
                    .tooltip(controls::long_tooltip(tooltip)),
            )
            .map(|row| match busy {
                Some(_) => row.child(Spinner::new().small().color(theme::text_dim())),
                None => row
                    .children(self.has_journal().then(|| {
                        let service = service.clone();
                        let tip = tr("Follow the logs");
                        hover_button("logs", "icons/file-text.svg", tip, group.clone(), cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_service_logs(&service, cx)
                            }))
                    }))
                    .child(self.more_button(target.clone(), group, cx)),
            });
        self.with_failure(row, &target, cx)
    }

    fn render_service_menu(
        &self,
        service: &Service,
        position: Point<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut items = Vec::new();
        if self.has_journal() {
            items.push(
                self.menu_item(
                    "service-logs",
                    tr("Follow logs"),
                    service,
                    cx,
                    |this, it, _, cx| this.open_service_logs(it, cx),
                )
                .icon("icons/file-text.svg"),
            );
        }
        let target = Target::Service(service.name.clone());
        let is_busy = self.busy_action(&target).is_some();
        let actions = ServiceAction::ALL
            .into_iter()
            .filter(|action| !is_busy && action.is_offered(service));
        let actions: Vec<ContextMenuItem> = actions
            .map(|action| {
                let (id, label, icon) = menu_words(action);
                self.menu_item(id, label, service, cx, move |this, service, window, cx| {
                    this.ask_for_service_action(service, action, window, cx)
                })
                .icon(icon)
            })
            .collect();
        if !items.is_empty() && !actions.is_empty() {
            items.push(ContextMenuItem::separator("service-separator"));
        }
        items.extend(actions);
        if items.is_empty() {
            items.push(ContextMenuItem::header(
                "service-nothing",
                tr("Nothing to do here"),
            ));
        }
        self.render_menu("server-service-menu", position, items, cx)
    }

    fn open_service_logs(&self, service: &Service, cx: &mut Context<Self>) {
        let label = trf!("{name} logs", name = service.name.label());
        self.open_terminal(&service.name.logs_command(), label, cx);
    }

    fn ask_for_service_action(
        &mut self,
        service: &Service,
        action: ServiceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = service.name.label();
        let request = Action::Service(service.name.clone(), action);
        let (title, message, confirm_label) = match action {
            ServiceAction::Start if service.name.takes_the_host_down() => (
                trf!("Start {name}?", name = name),
                tr("It shuts down, restarts or suspends the host, or stops most of what runs on it."),
                tr("Start"),
            ),
            ServiceAction::Start | ServiceAction::Enable => return self.run_action(request, cx),
            ServiceAction::Restart => (
                trf!("Restart {name}?", name = name),
                tr("It stops and starts again."),
                tr("Restart"),
            ),
            ServiceAction::Stop => (
                trf!("Stop {name}?", name = name),
                tr("It stays stopped until something starts it again."),
                tr("Stop"),
            ),
            ServiceAction::Disable => (
                trf!("Don't start {name} at boot?", name = name),
                tr("It goes on running now, but does not start with the host."),
                tr("Don't start"),
            ),
        };
        let is_connection = service.name.carries_the_connection();
        let warning = if is_connection {
            tr(" You may lose access to this host.")
        } else {
            ""
        };
        let question = Question {
            title: title.into(),
            message: format!("{message}{warning}").into(),
            preview: Some(action.command(&service.name).into()),
            confirm_label: confirm_label.into(),
            // Only a unit that takes the host down is asked about before a start.
            is_danger: is_connection || action == ServiceAction::Start,
        };
        self.confirm_action(question, request, window, cx);
    }
}

fn menu_words(action: ServiceAction) -> (&'static str, &'static str, &'static str) {
    match action {
        ServiceAction::Start => ("service-start", tr("Start"), "icons/play.svg"),
        ServiceAction::Restart => (
            "service-restart",
            tr("Restart\u{2026}"),
            "icons/rotate-cw.svg",
        ),
        ServiceAction::Stop => ("service-stop", tr("Stop\u{2026}"), "icons/square.svg"),
        ServiceAction::Enable => ("service-enable", tr("Start at boot"), "icons/power.svg"),
        ServiceAction::Disable => (
            "service-disable",
            tr("Don't start at boot\u{2026}"),
            "icons/power-off.svg",
        ),
    }
}

fn state_color(service: &Service, cx: &gpui::App) -> Hsla {
    match service.group {
        ServiceGroup::Failed => cx.theme().danger,
        ServiceGroup::Running if service.is_changing => theme::warning(),
        ServiceGroup::Running => theme::status_online(),
        ServiceGroup::Stopped => theme::text_dim(),
    }
}
