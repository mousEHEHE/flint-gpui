//! The rows and the menu of Docker and Podman containers.

use flint_core::remote_command::CommandOutput;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, Hsla, Pixels, Point, SharedString, Stateful, Window};
use gpui_component::{spinner::Spinner, ActiveTheme as _, Sizable as _};

use super::{group_title, hover_button, row_text, status_dot, Action, ServerTools, Target};
use crate::host_tools::containers::{self, Container, ContainerAction, ContainerState, Engine};
use crate::host_tools::{self, ToolError};
use crate::i18n::{tr, tr_in};
use crate::theme;
use crate::trf;
use crate::ui::confirm_dialog::Question;
use crate::ui::context_menu::ContextMenuItem;
use crate::ui::controls;

impl ServerTools {
    pub(super) fn render_containers(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let listing = &self.host.containers;
        let groups = containers::grouped(listing.rows.clone());
        let has_projects = groups.iter().any(|(project, _)| project.is_some());
        let mut rows = Vec::new();
        for (project, group) in &groups {
            if has_projects {
                let title = project.clone().unwrap_or_else(|| tr("Other").to_string());
                rows.push(group_title(title).into_any_element());
            }
            rows.extend(
                group
                    .iter()
                    .map(|container| self.render_container(container, cx)),
            );
        }
        if let Some((Target::Container(id), position)) = &self.menu {
            let container = listing.rows.iter().find(|container| container.id == *id);
            rows.extend(container.map(|it| self.render_container_menu(it, *position, cx)));
        }
        self.render_listing(listing, tr("No containers yet."), rows, cx)
    }

    fn render_container_menu(
        &self,
        container: &Container,
        position: Point<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let item =
            |id: &'static str,
             label: &'static str,
             run: fn(&mut Self, &Container, &mut Window, &mut Context<Self>)| {
                self.menu_item(id, label, container, cx, run)
            };
        let mut items = Vec::new();
        if container.state == ContainerState::Running {
            items.push(
                item("container-shell", tr("Shell"), |this, container, _, cx| {
                    this.open_shell(container, cx)
                })
                .icon("icons/terminal.svg"),
            );
        }
        items.push(
            item("container-logs", tr("Logs"), |this, container, _, cx| {
                this.open_logs(container, cx)
            })
            .icon("icons/file-text.svg"),
        );
        let target = Target::Container(container.id.clone());
        if self.busy_action(&target).is_none() {
            items.push(ContextMenuItem::separator("container-separator"));
            let actions = [
                item(
                    "container-start",
                    tr("Start"),
                    |this, container, window, cx| {
                        this.ask_for_action(container, ContainerAction::Start, window, cx)
                    },
                )
                .icon("icons/play.svg"),
                item(
                    "container-restart",
                    tr("Restart\u{2026}"),
                    |this, container, window, cx| {
                        this.ask_for_action(container, ContainerAction::Restart, window, cx)
                    },
                )
                .icon("icons/rotate-cw.svg"),
                item(
                    "container-stop",
                    tr("Stop\u{2026}"),
                    |this, container, window, cx| {
                        this.ask_for_action(container, ContainerAction::Stop, window, cx)
                    },
                )
                .icon("icons/square.svg"),
                item(
                    "container-remove",
                    tr_in("container", "Remove\u{2026}"),
                    |this, container, window, cx| {
                        this.ask_for_action(container, ContainerAction::Remove, window, cx)
                    },
                )
                .icon("icons/trash.svg")
                .danger(),
            ];
            items.extend(
                ContainerAction::ALL
                    .into_iter()
                    .zip(actions)
                    .filter(|(action, _)| action.is_offered(container.state))
                    .map(|(_, item)| item),
            );
        }
        self.render_menu("server-container-menu", position, items, cx)
    }

    fn render_container(&self, container: &Container, cx: &Context<Self>) -> AnyElement {
        let group: SharedString = format!("container-{}", container.id.as_str()).into();
        let target = Target::Container(container.id.clone());
        let busy = self.busy_action(&target);
        let details = match busy {
            Some(action) => action.progress().to_string(),
            None => format!("{} \u{b7} {}", container.status_text(), container.image),
        };
        let details_color = match container.has_failed() && busy.is_none() {
            true => cx.theme().danger,
            false => theme::text_dim(),
        };
        let tooltip: SharedString = format!("{}\n{details}", container.name).into();
        let row = self
            .target_row(group.clone(), target.clone(), cx)
            .child(status_dot(state_color(container, cx)))
            .child(
                row_text(container.name.clone(), None, details, details_color, cx)
                    .id("text")
                    .tooltip(controls::long_tooltip(tooltip)),
            )
            .map(|row| match busy {
                Some(_) => row.child(Spinner::new().small().color(theme::text_dim())),
                None => row.children(self.container_buttons(container, group, cx)),
            });
        self.with_failure(row, &target, cx)
    }

    /// Shown while the row is hovered; the rest is in the menu.
    fn container_buttons(
        &self,
        container: &Container,
        group: SharedString,
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let button = |id: &'static str, icon: &'static str, tip: &'static str| {
            hover_button(id, icon, tip, group.clone(), cx)
        };
        let mut buttons = Vec::new();
        let target = container.clone();
        if container.state == ContainerState::Running {
            buttons.push(
                button("shell", "icons/terminal.svg", tr("Open a shell in it"))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_shell(&target, cx))),
            );
        } else if container.state == ContainerState::Stopped {
            buttons.push(
                button("start", "icons/play.svg", tr("Start")).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let id = target.id.clone();
                        this.run_action(Action::Container(id, ContainerAction::Start), cx)
                    },
                )),
            );
        }
        let target = container.clone();
        buttons.push(
            button("logs", "icons/file-text.svg", tr("Follow the logs"))
                .on_click(cx.listener(move |this, _, _, cx| this.open_logs(&target, cx))),
        );
        let target = Target::Container(container.id.clone());
        buttons.push(self.more_button(target, group, cx));
        buttons
    }

    fn ask_for_action(
        &mut self,
        container: &Container,
        action: ContainerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = container.id.clone();
        let message = match action {
            ContainerAction::Start => return self.run_action(Action::Container(id, action), cx),
            ContainerAction::Restart => tr("Everything in it stops and starts again."),
            ContainerAction::Stop => tr("It stays stopped until something starts it again."),
            ContainerAction::Remove => {
                tr("Files it wrote outside its volumes are lost. The volumes and the image stay.")
            }
        };
        let mut command = action.command(self.engine(), &id);
        if self.host.is_sudo {
            command = host_tools::with_sudo(&command);
        }
        let question = Question {
            title: action.question(&container.name).into(),
            message: message.into(),
            preview: Some(command.into()),
            confirm_label: action.label().into(),
            is_danger: action == ContainerAction::Remove,
        };
        self.confirm_action(question, Action::Container(id, action), window, cx);
    }

    fn open_logs(&self, container: &Container, cx: &mut Context<Self>) {
        let command = containers::logs_command(self.engine(), &container.id, self.host.is_sudo);
        self.open_terminal(&command, trf!("{name} logs", name = container.name), cx);
    }

    fn open_shell(&self, container: &Container, cx: &mut Context<Self>) {
        let command = containers::shell_command(self.engine(), &container.id, self.host.is_sudo);
        self.open_terminal(&command, container.name.clone(), cx);
    }
}

pub(super) fn read_containers(
    engine: Engine,
    used_sudo: bool,
    output: &CommandOutput,
) -> Result<Vec<Container>, ToolError> {
    // A cut list has no exit code.
    if output.is_success() || output.is_truncated {
        Ok(containers::parse_containers(&output.stdout))
    } else {
        Err(containers::failure(engine, used_sudo, output))
    }
}

fn state_color(container: &Container, cx: &gpui::App) -> Hsla {
    match container.state {
        ContainerState::Running if container.is_unhealthy() => cx.theme().danger,
        ContainerState::Running => theme::status_online(),
        ContainerState::Paused | ContainerState::Restarting => theme::warning(),
        ContainerState::Stopped if container.has_failed() => cx.theme().danger,
        ContainerState::Stopped => theme::text_dim(),
    }
}
