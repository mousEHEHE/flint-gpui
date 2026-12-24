//! The Tools tab: the host's containers, open ports and tmux sessions. It
//! reads one list at a time, and only while that list is on screen.

use std::time::{Duration, Instant};

use flint_core::remote_command::{CommandError, CommandOutput};
use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    div, AnyElement, ClipboardItem, Context, Div, Hsla, Pixels, Point, SharedString, Stateful,
    Task, WeakEntity, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, IconName, Sizable as _, StyledExt as _,
};

use super::{note, row_button, segment, segments};
use crate::connection::is_loopback_bind;
use crate::host_tools::containers::{
    self, Container, ContainerAction, ContainerId, ContainerState, Engine,
};
use crate::host_tools::ports::{self, OpenPort};
use crate::host_tools::tmux::{self, TmuxSession};
use crate::host_tools::{self, Programs, Tool, ToolError};
use crate::ssh::{ForwardState, SshConnection};
use crate::theme;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::context_menu::{ContextMenu, ContextMenuItem};
use crate::ui::name_dialog::{self, NameRequest};
use crate::ui::rems_from_px;
use crate::ui::server_session::{ForwardRuntime, ServerSession};

const REFRESH: Duration = Duration::from_secs(5);
/// Every sudo call is a line in the host's log.
const SUDO_REFRESH: Duration = Duration::from_secs(30);
const LIST_LIMIT: Duration = Duration::from_secs(15);
/// Docker gives a container 10 seconds to stop, and some ask for more.
const ACTION_LIMIT: Duration = Duration::from_secs(90);

type Answer = Result<CommandOutput, CommandError>;

struct Listing<T> {
    rows: Vec<T>,
    error: Option<ToolError>,
    is_loaded: bool,
    is_cut: bool,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            error: None,
            is_loaded: false,
            is_cut: false,
        }
    }
}

impl<T> Listing<T> {
    /// A host that was too slow this time keeps its last rows; one that
    /// answered with an error has none that are still true.
    fn take(
        &mut self,
        answer: Answer,
        read: impl FnOnce(&CommandOutput) -> Result<Vec<T>, ToolError>,
    ) {
        let output = match answer {
            Ok(output) => output,
            Err(error) => {
                self.error = Some(error.into());
                return;
            }
        };
        let (rows, error) = match read(&output) {
            Ok(rows) => (rows, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        *self = Self {
            is_loaded: error.is_none(),
            is_cut: output.is_truncated,
            rows,
            error,
        };
    }
}

/// What one connection told. A reconnect starts over with an empty one.
#[derive(Default)]
struct HostData {
    /// The session's `connection_generation` it belongs to.
    generation: u64,
    programs: Option<Programs>,
    is_probed: bool,
    probe_error: Option<ToolError>,
    containers: Listing<Container>,
    ports: Listing<OpenPort>,
    tmux: Listing<TmuxSession>,
    /// The engine answers this user only through sudo.
    is_sudo: bool,
    /// In the order they were asked for; the first one runs.
    actions: Vec<(ContainerId, ContainerAction)>,
    failures: Vec<(ContainerId, String)>,
}

enum Work {
    Probe,
    List(Tool),
    Act(ContainerId, ContainerAction),
}

struct Job {
    connection: SshConnection,
    generation: u64,
    engine: Engine,
    is_sudo: bool,
    work: Work,
}

pub(super) struct ServerTools {
    session: WeakEntity<ServerSession>,
    /// The first one the host has until the user picks another.
    picked: Option<Tool>,
    host: HostData,
    menu: Option<(ContainerId, Point<Pixels>)>,
    last_rendered: Option<Instant>,
    /// Every job ends in a redraw, so no render since this means off screen.
    last_settled: Option<Instant>,
    /// Nothing is read until the next render or click.
    is_paused: bool,
    wake: mpsc::UnboundedSender<()>,
    _poll_task: Task<()>,
}

impl ServerTools {
    pub(super) fn new(session: WeakEntity<ServerSession>, cx: &mut Context<Self>) -> Self {
        // For its forwards and the state of its connection.
        if let Some(session) = session.upgrade() {
            cx.observe(&session, |_, _, cx| cx.notify()).detach();
        }
        let (wake, mut woken) = mpsc::unbounded();
        let poll_task = cx.spawn(async move |this, cx| {
            let mut delay = REFRESH;
            loop {
                let timer = cx.background_executor().timer(delay);
                futures::future::select(timer, woken.next()).await;
                while woken.try_recv().is_ok() {}
                let Ok(job) = this.update(cx, |tools, cx| tools.next_job(cx)) else {
                    break;
                };
                let Some(job) = job else {
                    delay = REFRESH;
                    continue;
                };
                let (answer, used_sudo) = job.run().await;
                let Ok(next) = this.update(cx, |tools, cx| {
                    let delay = tools.settle(job, answer, used_sudo, cx);
                    tools.last_settled = Some(Instant::now());
                    cx.notify();
                    delay
                }) else {
                    break;
                };
                delay = next;
            }
        });
        Self {
            session,
            picked: None,
            host: HostData::default(),
            menu: None,
            last_rendered: None,
            last_settled: None,
            is_paused: true,
            wake,
            _poll_task: poll_task,
        }
    }

    fn wake(&mut self) {
        self.is_paused = false;
        self.wake.unbounded_send(()).ok();
    }

    fn is_on_screen(&self) -> bool {
        self.last_rendered
            .is_some_and(|rendered| self.last_settled.is_none_or(|settled| rendered >= settled))
    }

    /// The tool on screen: the picked one if the host has it.
    fn tool(&self) -> Option<Tool> {
        let tools = self.host.programs?.tools();
        self.picked
            .filter(|tool| tools.contains(tool))
            .or(tools.first().copied())
    }

    fn next_job(&mut self, cx: &mut Context<Self>) -> Option<Job> {
        self.is_paused = true;
        let session = self.session.upgrade()?;
        let session = session.read(cx);
        let generation = session.connection_generation;
        if !session.is_connected() {
            return None;
        }
        let connection = session.connection.clone()?;
        if self.host.generation != generation {
            self.host = HostData {
                generation,
                ..HostData::default()
            };
            cx.notify();
        }
        let work = self.next_work()?;
        self.is_paused = false;
        let programs = self.host.programs.unwrap_or_default();
        Some(Job {
            connection,
            generation,
            engine: programs.engine.unwrap_or(Engine::Docker),
            is_sudo: self.host.is_sudo,
            work,
        })
    }

    fn next_work(&self) -> Option<Work> {
        if let Some((id, action)) = self.host.actions.first() {
            return Some(Work::Act(id.clone(), *action));
        }
        if !self.is_on_screen() {
            return None;
        }
        if !self.host.is_probed {
            return Some(Work::Probe);
        }
        let tool = self.tool()?;
        let error = self.host.containers.error.as_ref();
        if tool == Tool::Docker && error.is_some_and(|error| error.is_permission) {
            return None;
        }
        Some(Work::List(tool))
    }

    /// Takes in what a job brought and says when to look again.
    fn settle(
        &mut self,
        job: Job,
        answer: Answer,
        used_sudo: bool,
        cx: &mut Context<Self>,
    ) -> Duration {
        let generation = self
            .session
            .upgrade()
            .map(|session| session.read(cx).connection_generation);
        if generation != Some(job.generation) || self.host.generation != job.generation {
            return Duration::ZERO;
        }
        let engine = job.engine;
        let host = &mut self.host;
        match job.work {
            Work::Probe => match read_programs(answer) {
                Ok(programs) => {
                    host.programs = Some(programs);
                    host.is_probed = true;
                    host.probe_error = None;
                    return Duration::ZERO;
                }
                Err(error) => host.probe_error = Some(error),
            },
            Work::List(Tool::Docker) => {
                host.is_sudo = used_sudo && matches!(&answer, Ok(output) if output.is_success());
                host.containers
                    .take(answer, |output| read_containers(engine, used_sudo, output));
                if host.is_sudo {
                    return SUDO_REFRESH;
                }
            }
            Work::List(Tool::Ports) => host.ports.take(answer, ports::read_ports),
            Work::List(Tool::Tmux) => host.tmux.take(answer, tmux::read_sessions),
            Work::Act(id, _) => {
                if !host.actions.is_empty() {
                    host.actions.remove(0);
                }
                if let Some(message) = action_failure(engine, used_sudo, answer) {
                    tracing::warn!(container = id.as_str(), message, "container action failed");
                    host.failures.push((id, message));
                }
                return Duration::ZERO;
            }
        }
        REFRESH
    }

    fn pick(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.picked = Some(tool);
        self.menu = None;
        self.wake();
        cx.notify();
    }

    /// Looks again now, also for programs installed since, and as the user
    /// first where sudo was needed or refused.
    fn start_over(&mut self, cx: &mut Context<Self>) {
        self.host.is_probed = false;
        self.host.probe_error = None;
        self.host.is_sudo = false;
        self.host.containers.error = None;
        self.host.failures.clear();
        self.wake();
        cx.notify();
    }

    fn is_busy(&self, id: &ContainerId) -> Option<ContainerAction> {
        let action = self.host.actions.iter().find(|(busy, _)| busy == id);
        action.map(|(_, action)| *action)
    }

    fn run_action(&mut self, id: ContainerId, action: ContainerAction, cx: &mut Context<Self>) {
        if self.is_busy(&id).is_some() {
            return;
        }
        self.host.failures.retain(|(failed, _)| *failed != id);
        self.host.actions.push((id, action));
        self.wake();
        cx.notify();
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
            ContainerAction::Start => return self.run_action(id, action, cx),
            ContainerAction::Restart => "Everything in it stops and starts again.",
            ContainerAction::Stop => "It stays stopped until something starts it again.",
            ContainerAction::Remove => {
                "Files it wrote outside its volumes are lost. The volumes and the image stay."
            }
        };
        let mut command = action.command(self.engine(), &id);
        if self.host.is_sudo {
            command = containers::with_sudo(&command);
        }
        let question = Question {
            title: format!("{} {}?", action.label(), container.name).into(),
            message: message.into(),
            preview: Some(command.into()),
            confirm_label: action.label().into(),
            is_danger: action == ContainerAction::Remove,
        };
        let generation = self.host.generation;
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| {
                // A reconnect while the question was open asked for a new look.
                if this.host.generation == generation {
                    this.run_action(id.clone(), action, cx);
                }
            })
            .ok();
        });
    }

    fn engine(&self) -> Engine {
        let programs = self.host.programs.unwrap_or_default();
        programs.engine.unwrap_or(Engine::Docker)
    }

    fn open_terminal(&self, command: &str, label: String, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| {
                session.run_in_new_terminal(command, label, cx)
            })
            .ok();
    }

    fn open_logs(&self, container: &Container, cx: &mut Context<Self>) {
        let command = containers::logs_command(self.engine(), &container.id, self.host.is_sudo);
        self.open_terminal(&command, format!("{} logs", container.name), cx);
    }

    fn open_shell(&self, container: &Container, cx: &mut Context<Self>) {
        let command = containers::shell_command(self.engine(), &container.id, self.host.is_sudo);
        self.open_terminal(&command, container.name.clone(), cx);
    }

    fn ask_for_tmux_session(&self, window: &mut Window, cx: &mut Context<Self>) {
        let request = NameRequest {
            title: "New tmux session",
            initial: "main".to_string(),
            placeholder: "Name",
            confirm_label: "Open",
        };
        let this = cx.weak_entity();
        name_dialog::ask(request, window, cx, move |name, _, cx| {
            let command = tmux::new_session_command(name);
            this.update(cx, |this, cx| {
                this.open_terminal(&command, format!("tmux {name}"), cx)
            })
            .ok();
            Ok(())
        });
    }

    fn render_picker(&self, programs: Programs, cx: &Context<Self>) -> Div {
        let current = self.tool();
        let options = programs.tools().into_iter().map(|tool| {
            let (id, label) = match tool {
                Tool::Docker => ("server-tool-docker", self.engine().label()),
                Tool::Ports => ("server-tool-ports", "Ports"),
                Tool::Tmux => ("server-tool-tmux", "tmux"),
            };
            segment(id, label, current == Some(tool), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.pick(tool, cx)))
        });
        h_flex()
            .gap(rems_from_px(6.))
            .child(segments().children(options))
            .child(
                row_button("server-tools-refresh", "icons/rotate-cw.svg", "Refresh", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.start_over(cx))),
            )
    }

    fn render_error(&self, error: &ToolError, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .py(rems_from_px(8.))
            .gap(rems_from_px(8.))
            .items_start()
            .child(
                div()
                    .w_full()
                    .text_size(rems_from_px(12.))
                    .text_color(cx.theme().foreground)
                    .child(error.title.clone()),
            )
            .children(error.detail.clone().map(|detail| {
                div()
                    .w_full()
                    .font_family(theme::mono_font())
                    .text_size(rems_from_px(11.))
                    .text_color(theme::text_dim())
                    .child(detail)
            }))
            .child(
                Button::new("server-tools-retry")
                    .small()
                    .child("Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.start_over(cx))),
            )
            .into_any_element()
    }

    /// The error above the rows that are left, or what stands in for them.
    fn render_listing<T>(
        &self,
        listing: &Listing<T>,
        empty: &'static str,
        rows: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut children = Vec::new();
        match &listing.error {
            Some(error) => children.push(self.render_error(error, cx)),
            None if !listing.is_loaded => {
                children.push(note("Reading the server\u{2026}").into_any_element())
            }
            None if listing.rows.is_empty() => children.push(note(empty).into_any_element()),
            None => {}
        }
        children.extend(rows);
        if listing.is_cut {
            let text = "The list is too long to show in full.";
            children.push(note(text).into_any_element());
        }
        children
    }

    fn render_containers(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let listing = &self.host.containers;
        let groups = containers::grouped(listing.rows.clone());
        let has_projects = groups.iter().any(|(project, _)| project.is_some());
        let mut rows = Vec::new();
        for (project, group) in &groups {
            if has_projects {
                let title = project.clone().unwrap_or_else(|| "Other".to_string());
                rows.push(group_title(title).into_any_element());
            }
            rows.extend(
                group
                    .iter()
                    .map(|container| self.render_container(container, cx)),
            );
        }
        let menu = self.menu.as_ref().and_then(|(id, position)| {
            let container = listing.rows.iter().find(|container| container.id == *id)?;
            Some(self.render_menu(container, *position, cx))
        });
        rows.extend(menu);
        self.render_listing(listing, "No containers yet.", rows, cx)
    }

    fn render_menu(
        &self,
        container: &Container,
        position: Point<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let item =
            |id: &'static str,
             label: &'static str,
             run: fn(&mut Self, &Container, &mut Window, &mut Context<Self>)| {
                let this = cx.weak_entity();
                let container = container.clone();
                ContextMenuItem::new(id, label, move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.menu = None;
                        run(this, &container, window, cx);
                        cx.notify();
                    })
                    .ok();
                })
            };
        let mut items = Vec::new();
        if container.state == ContainerState::Running {
            items.push(
                item("container-shell", "Shell", |this, container, _, cx| {
                    this.open_shell(container, cx)
                })
                .icon("icons/terminal.svg"),
            );
        }
        items.push(
            item("container-logs", "Logs", |this, container, _, cx| {
                this.open_logs(container, cx)
            })
            .icon("icons/file-text.svg"),
        );
        if self.is_busy(&container.id).is_none() {
            items.push(ContextMenuItem::separator("container-separator"));
            let actions = [
                item("container-start", "Start", |this, container, window, cx| {
                    this.ask_for_action(container, ContainerAction::Start, window, cx)
                })
                .icon("icons/play.svg"),
                item(
                    "container-restart",
                    "Restart\u{2026}",
                    |this, container, window, cx| {
                        this.ask_for_action(container, ContainerAction::Restart, window, cx)
                    },
                )
                .icon("icons/rotate-cw.svg"),
                item(
                    "container-stop",
                    "Stop\u{2026}",
                    |this, container, window, cx| {
                        this.ask_for_action(container, ContainerAction::Stop, window, cx)
                    },
                )
                .icon("icons/square.svg"),
                item(
                    "container-remove",
                    "Remove\u{2026}",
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
        ContextMenu::new(
            "server-container-menu",
            position,
            gpui::Anchor::TopLeft,
            cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }),
            items,
        )
        .into_any_element()
    }

    fn render_container(&self, container: &Container, cx: &Context<Self>) -> AnyElement {
        let id = container.id.as_str();
        let group: SharedString = format!("container-{id}").into();
        let busy = self.is_busy(&container.id);
        let details = match busy {
            Some(action) => action.progress().to_string(),
            None => format!("{} \u{b7} {}", container.status, container.image),
        };
        let tooltip: SharedString = format!("{}\n{details}", container.name).into();
        let failure = self
            .host
            .failures
            .iter()
            .find(|(failed, _)| *failed == container.id);
        let menu_id = container.id.clone();
        let row = tool_row(group.clone())
            .group(group.clone())
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.menu = Some((menu_id.clone(), event.position));
                    cx.notify();
                }),
            )
            .child(status_dot(container, cx))
            .child(
                row_text(container.name.clone(), None, details, theme::text_dim(), cx)
                    .id("text")
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
            )
            .map(|row| match busy {
                Some(_) => row.child(Spinner::new().small().color(theme::text_dim())),
                None => row.children(self.container_buttons(container, group, cx)),
            });
        v_flex()
            .child(row)
            .children(failure.map(|(_, message)| {
                div()
                    .px(rems_from_px(8.))
                    .pb(rems_from_px(6.))
                    .text_size(rems_from_px(11.5))
                    .text_color(cx.theme().danger)
                    .child(message.clone())
            }))
            .into_any_element()
    }

    /// Shown while the row is hovered; the rest is in the menu.
    fn container_buttons(
        &self,
        container: &Container,
        group: SharedString,
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let button = |id: &'static str, icon: &'static str, tip: &'static str| {
            row_button(id, icon, tip, cx)
                .opacity(0.)
                .group_hover(group.clone(), |s| s.opacity(1.))
                .focus_visible(|s| s.opacity(1.).border_1().border_color(theme::focus_ring()))
        };
        let mut buttons = Vec::new();
        let target = container.clone();
        if container.state == ContainerState::Running {
            buttons.push(
                button("shell", "icons/terminal.svg", "Open a shell in it")
                    .on_click(cx.listener(move |this, _, _, cx| this.open_shell(&target, cx))),
            );
        } else if container.state == ContainerState::Stopped {
            buttons.push(
                button("start", "icons/play.svg", "Start").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.run_action(target.id.clone(), ContainerAction::Start, cx)
                    },
                )),
            );
        }
        let target = container.clone();
        buttons.push(
            button("logs", "icons/file-text.svg", "Follow the logs")
                .on_click(cx.listener(move |this, _, _, cx| this.open_logs(&target, cx))),
        );
        let menu_id = container.id.clone();
        buttons.push(
            button("more", "icons/ellipsis.svg", "More").on_click(cx.listener(
                move |this, event: &gpui::ClickEvent, _, cx| {
                    this.menu = Some((menu_id.clone(), event.position()));
                    cx.notify();
                },
            )),
        );
        buttons
    }

    fn render_ports(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let forwards: Vec<ForwardRuntime> = self
            .session
            .upgrade()
            .map(|session| session.read(cx).forwards.clone())
            .unwrap_or_default();
        let listing = &self.host.ports;
        let rows = listing
            .rows
            .iter()
            .map(|open| self.render_port(open, &forwards, cx))
            .collect();
        self.render_listing(listing, "Nothing listens on a TCP port here.", rows, cx)
    }

    fn render_port(
        &self,
        open: &OpenPort,
        forwards: &[ForwardRuntime],
        cx: &Context<Self>,
    ) -> AnyElement {
        let process = open.processes.join(", ");
        let id: SharedString =
            format!("port-{}-{}-{process}", open.port, open.target_host()).into();
        let title = format!("{}  {process}", open.port);
        let mut ours = forwards.iter().filter(|forward| forward.leads_to(open));
        let bound = ours.clone().find_map(|forward| match forward.state {
            ForwardState::Bound { bound_port, .. }
                if is_loopback_bind(&forward.spec.bind_address) =>
            {
                Some((forward.spec.id.clone(), bound_port))
            }
            _ => None,
        });
        let failure = ours.find_map(|forward| forward.failure());
        let (details, color) = match (&bound, failure) {
            (Some((_, port)), _) => (format!("127.0.0.1:{port}"), theme::status_online()),
            (None, Some(reason)) => (reason.to_string(), theme::run_red()),
            (None, None) => (open.scope(), theme::text_dim()),
        };
        let warning = open.exposed_service().map(|service| {
            let text = format!("{service} is open to the network, not only to this host");
            div()
                .id("warning")
                .flex_none()
                .text_size(rems_from_px(11.))
                .font_semibold()
                .text_color(theme::warning())
                .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                .child("PUBLIC")
                .into_any_element()
        });
        let tooltip: SharedString = format!("{title}\n{details}").into();
        let row = tool_row(id).child(
            row_text(title, warning, details, color, cx)
                .id("text")
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
        );
        let row = match bound {
            Some((forward_id, port)) => row.children(self.forwarded_buttons(
                forward_id,
                format!("127.0.0.1:{port}"),
                open.local_url(port),
                cx,
            )),
            None => {
                let open = open.clone();
                row.child(
                    Button::new("forward")
                        .ghost()
                        .small()
                        .child("Forward")
                        .tooltip("Open it on this computer until you disconnect")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.session
                                .update(cx, |session, cx| session.forward_open_port(&open, cx))
                                .ok();
                        })),
                )
            }
        };
        row.into_any_element()
    }

    fn forwarded_buttons(
        &self,
        forward_id: String,
        address: String,
        url: String,
        cx: &Context<Self>,
    ) -> [Stateful<Div>; 3] {
        [
            row_button("open", "icons/external-link.svg", "Open in browser", cx)
                .on_click(move |_, _, cx| cx.open_url(&url)),
            row_button("copy", "icons/copy.svg", "Copy the address", cx).on_click(
                move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                },
            ),
            row_button("stop", "icons/x.svg", "Stop forwarding", cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.session
                        .update(cx, |session, cx| {
                            session.toggle_forward(forward_id.clone(), cx)
                        })
                        .ok();
                },
            )),
        ]
    }

    fn render_tmux(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let listing = &self.host.tmux;
        let rows = listing
            .rows
            .iter()
            .map(|session| self.render_tmux_session(session, cx))
            .collect();
        let empty = "No sessions yet. What runs in one goes on after you disconnect.";
        let mut children = self.render_listing(listing, empty, rows, cx);
        if listing.is_loaded {
            let new_session = Button::new("server-tmux-new")
                .small()
                .ghost()
                .icon(IconName::Plus)
                .child("New session")
                .on_click(cx.listener(|this, _, window, cx| this.ask_for_tmux_session(window, cx)));
            children.push(h_flex().child(new_session).into_any_element());
        }
        children
    }

    fn render_tmux_session(&self, session: &TmuxSession, cx: &Context<Self>) -> AnyElement {
        let command = session.attach_command();
        let label = format!("tmux {}", session.name);
        let mut details = match session.windows {
            1 => "1 window".to_string(),
            count => format!("{count} windows"),
        };
        if session.is_attached {
            details.push_str(" \u{b7} attached");
        }
        tool_row(command.clone().into())
            .child(row_text(
                session.name.clone(),
                None,
                details,
                theme::text_dim(),
                cx,
            ))
            .child(
                row_button("attach", "icons/terminal.svg", "Attach in a new tab", cx).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.open_terminal(&command, label.clone(), cx)
                    }),
                ),
            )
            .into_any_element()
    }

    fn render_content(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let is_connected = self
            .session
            .upgrade()
            .is_some_and(|session| session.read(cx).is_connected());
        if !is_connected {
            return vec![note("Not connected.").into_any_element()];
        }
        if let Some(error) = &self.host.probe_error {
            return vec![self.render_error(error, cx)];
        }
        let Some(programs) = self.host.programs else {
            return vec![note("Looking for tools\u{2026}").into_any_element()];
        };
        let Some(tool) = self.tool() else {
            let nothing = ToolError::new(
                "Nothing to show here. This tab lists Docker and Podman containers, open ports \
                 and tmux sessions, and this host has none of these programs.",
                None,
            );
            return vec![self.render_error(&nothing, cx)];
        };
        let list = match tool {
            Tool::Docker => self.render_containers(cx),
            Tool::Ports => self.render_ports(cx),
            Tool::Tmux => self.render_tmux(cx),
        };
        vec![
            self.render_picker(programs, cx).into_any_element(),
            v_flex()
                .gap(rems_from_px(2.))
                .children(list)
                .into_any_element(),
        ]
    }
}

impl Render for ServerTools {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_rendered = Some(Instant::now());
        if self.is_paused {
            self.wake();
        }
        v_flex()
            .w_full()
            .gap(rems_from_px(10.))
            .children(self.render_content(cx))
    }
}

impl Job {
    /// The answer, and whether it came through sudo.
    async fn run(&self) -> (Answer, bool) {
        let run = |script: &'static str| self.connection.run_script(script, None, LIST_LIMIT);
        match &self.work {
            Work::Probe => (run(host_tools::PROBE_SCRIPT).await, false),
            Work::List(Tool::Ports) => (run(ports::LIST_SCRIPT).await, false),
            Work::List(Tool::Tmux) => (run(tmux::LIST_SCRIPT).await, false),
            Work::List(Tool::Docker) => {
                let command = containers::list_command(self.engine);
                self.run_engine(&command, LIST_LIMIT).await
            }
            Work::Act(id, action) => {
                let command = action.command(self.engine, id);
                self.run_engine(&command, ACTION_LIMIT).await
            }
        }
    }

    /// As the user first; sudo only when the engine refused the user.
    async fn run_engine(&self, command: &str, limit: Duration) -> (Answer, bool) {
        if !self.is_sudo {
            let answer = self.connection.run_script(command, None, limit).await;
            if !matches!(&answer, Ok(output) if containers::is_permission_error(output)) {
                return (answer, false);
            }
        }
        let command = containers::with_sudo(command);
        let answer = self.connection.run_script(&command, None, limit).await;
        (answer, true)
    }
}

fn read_programs(answer: Answer) -> Result<Programs, ToolError> {
    let output = answer?;
    if !output.is_success() {
        return Err(ToolError::new(
            "The host could not run a shell script.",
            Some(host_tools::host_message(&output)),
        ));
    }
    Ok(host_tools::parse_programs(&output.stdout))
}

fn read_containers(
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

/// `None` when it worked.
fn action_failure(engine: Engine, used_sudo: bool, answer: Answer) -> Option<String> {
    let output = match answer {
        Ok(output) => output,
        Err(CommandError::TimedOut) => {
            let seconds = ACTION_LIMIT.as_secs();
            return Some(format!(
                "No answer after {seconds} seconds. It may still be going on."
            ));
        }
        Err(error) => return Some(ToolError::from(error).title),
    };
    if output.is_success() {
        return None;
    }
    let error = containers::failure(engine, used_sudo, &output);
    if error.is_permission {
        return Some(error.title);
    }
    Some(error.detail.unwrap_or(error.title))
}

fn group_title(text: String) -> Div {
    div()
        .px(rems_from_px(8.))
        .pt(rems_from_px(8.))
        .pb(rems_from_px(2.))
        .truncate()
        .text_size(rems_from_px(11.))
        .font_semibold()
        .text_color(theme::text_dim())
        .child(text)
}

fn tool_row(id: SharedString) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap(rems_from_px(4.))
        .pl(rems_from_px(8.))
        .pr(rems_from_px(4.))
        .py(rems_from_px(5.))
        .rounded(rems_from_px(theme::row_radius()))
        .hover(|s| s.bg(theme::row_hover()))
}

/// Two lines: a name with an optional tag, and what there is to say about it.
fn row_text(
    name: String,
    tag: Option<AnyElement>,
    details: String,
    details_color: Hsla,
    cx: &gpui::App,
) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(rems_from_px(2.))
        .child(
            h_flex()
                .gap(rems_from_px(6.))
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(rems_from_px(12.5))
                        .text_color(cx.theme().foreground)
                        .child(name),
                )
                .children(tag),
        )
        .child(
            div()
                .truncate()
                .text_size(rems_from_px(11.))
                .text_color(details_color)
                .child(details),
        )
}

fn status_dot(container: &Container, cx: &gpui::App) -> Div {
    let color = match container.state {
        ContainerState::Running if container.is_unhealthy() => cx.theme().danger,
        ContainerState::Running => theme::status_online(),
        ContainerState::Paused | ContainerState::Restarting => theme::warning(),
        ContainerState::Stopped => theme::text_dim(),
    };
    div()
        .flex_none()
        .mr(rems_from_px(4.))
        .size(rems_from_px(7.))
        .rounded_full()
        .bg(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str, stderr: &str, exit_code: Option<u32>) -> CommandOutput {
        CommandOutput {
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            exit_code,
            is_truncated: exit_code.is_none(),
        }
    }

    #[test]
    fn a_slow_host_keeps_its_rows_and_a_failed_one_does_not() {
        let read = |output: &CommandOutput| match output.is_success() {
            true => Ok(vec![output.stdout.clone()]),
            false => Err(ToolError::new("failed", None)),
        };
        let mut listing = Listing::default();
        assert!(!listing.is_loaded);
        listing.take(Ok(output("row", "", Some(0))), read);
        assert!(listing.is_loaded && listing.error.is_none());

        listing.take(Err(CommandError::TimedOut), read);
        assert_eq!(listing.rows, ["row"]);
        assert!(listing.error.is_some());

        listing.take(Ok(output("", "", Some(1))), read);
        assert!(listing.rows.is_empty() && !listing.is_loaded);
        assert_eq!(
            listing.error.map(|error| error.title).as_deref(),
            Some("failed")
        );
    }

    fn tools_on_screen() -> ServerTools {
        let now = Instant::now();
        ServerTools {
            session: WeakEntity::new_invalid(),
            picked: None,
            host: HostData {
                programs: Some(host_tools::parse_programs("docker\nss\n")),
                is_probed: true,
                ..HostData::default()
            },
            menu: None,
            last_rendered: Some(now),
            last_settled: Some(now),
            is_paused: false,
            wake: mpsc::unbounded().0,
            _poll_task: Task::ready(()),
        }
    }

    #[test]
    fn lists_are_read_only_while_they_are_on_screen() {
        let mut tools = tools_on_screen();
        assert!(matches!(tools.next_work(), Some(Work::List(Tool::Docker))));
        tools.picked = Some(Tool::Ports);
        assert!(matches!(tools.next_work(), Some(Work::List(Tool::Ports))));
        // Picked on another host, but this one has no tmux.
        tools.picked = Some(Tool::Tmux);
        assert!(matches!(tools.next_work(), Some(Work::List(Tool::Docker))));

        // No render after the last job: the tab is hidden.
        tools.last_settled = Some(Instant::now() + Duration::from_secs(1));
        assert!(tools.next_work().is_none());
        // What the user asked for goes on all the same.
        let line = r#"{"ID":"a6806db8d278","Names":"web","State":"running"}"#;
        let id = containers::parse_containers(line)[0].id.clone();
        tools.host.actions.push((id, ContainerAction::Restart));
        assert!(matches!(
            tools.next_work(),
            Some(Work::Act(_, ContainerAction::Restart))
        ));
    }

    #[test]
    fn a_refused_user_is_not_tried_again_by_itself() {
        let mut tools = tools_on_screen();
        let refused = output("", "sudo: a password is required", Some(1));
        tools.host.containers.take(Ok(refused), |output| {
            read_containers(Engine::Docker, true, output)
        });
        assert!(tools.next_work().is_none());
        tools.picked = Some(Tool::Ports);
        assert!(tools.next_work().is_some());
    }

    #[test]
    fn a_cut_container_list_shows_what_came() {
        let line = r#"{"ID":"a6806db8d278","Names":"web","State":"running"}"#;
        let cut = output(&format!("{line}\n{{\"ID\":\"b6"), "", None);
        let rows = read_containers(Engine::Docker, false, &cut).unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn a_failed_action_says_why() {
        let failure = |answer| action_failure(Engine::Docker, true, answer);
        assert_eq!(failure(Ok(output("web\n", "", Some(0)))), None);
        assert_eq!(
            failure(Ok(output(
                "",
                "Error response from daemon: conflict\n",
                Some(1)
            )))
            .as_deref(),
            Some("Error response from daemon: conflict")
        );
        let refused = failure(Ok(output("", "sudo: a password is required\n", Some(1))));
        assert!(refused.unwrap().contains("docker group"));
        assert!(failure(Err(CommandError::TimedOut))
            .unwrap()
            .contains("90 seconds"));
    }
}
