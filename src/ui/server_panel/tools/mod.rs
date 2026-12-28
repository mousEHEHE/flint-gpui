//! The Tools tab: the host's containers, services, processes, open ports and
//! tmux sessions. It reads one list at a time, and only while that list is on
//! screen.

mod containers;
mod ports;
mod processes;
mod services;
mod tmux;

use std::time::{Duration, Instant};

use flint_core::remote_command::{CommandError, CommandOutput};
use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    div, AnyElement, Context, Div, Entity, Hsla, Pixels, Point, SharedString, Stateful, Task,
    WeakEntity, Window,
};
use gpui_component::{
    h_flex,
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _, StyledExt as _,
};

use super::{note, row_button, row_card, segment, segments};
use crate::host_tools::containers::{Container, ContainerAction, ContainerId, Engine};
use crate::host_tools::ports::OpenPort;
use crate::host_tools::processes::{
    Clock, Process, ProcessId, ProcessOrder, ProcessSource, Signal,
};
use crate::host_tools::services::{Service, ServiceAction, UnitName};
use crate::host_tools::tmux::TmuxSession;
use crate::host_tools::{self, Programs, Tool, ToolError};
use crate::i18n::tr;
use crate::ssh::SshConnection;
use crate::theme;
use crate::ui::confirm_dialog::{self, Question};
use crate::ui::context_menu::{ContextMenu, ContextMenuItem};
use crate::ui::controls::TrPlaceholder as _;
use crate::ui::server_session::ServerSession;
use crate::ui::{controls, rems_from_px};
use crate::{key, trf};

const REFRESH: Duration = Duration::from_secs(5);
/// Every sudo call is a line in the host's log.
const SUDO_REFRESH: Duration = Duration::from_secs(30);
const LIST_LIMIT: Duration = Duration::from_secs(15);
/// Docker gives a container 10 seconds to stop, and some ask for more.
const ACTION_LIMIT: Duration = Duration::from_secs(90);
/// What a process uses shows only after a second reading.
const SECOND_READING: Duration = Duration::from_secs(1);
/// A process needs a moment to end before the list is read again.
const TIME_TO_END: Duration = Duration::from_millis(500);
const ROW_LIMIT: usize = 200;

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

/// The row that an action, a failure or the menu belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Container(ContainerId),
    Service(UnitName),
    Process(ProcessId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Container(ContainerId, ContainerAction),
    Service(UnitName, ServiceAction),
    Process(ProcessId, Signal),
}

impl Action {
    fn target(&self) -> Target {
        match self {
            Self::Container(id, _) => Target::Container(id.clone()),
            Self::Service(name, _) => Target::Service(name.clone()),
            Self::Process(id, _) => Target::Process(id.clone()),
        }
    }

    fn progress(&self) -> &'static str {
        match self {
            Self::Container(_, action) => action.progress(),
            Self::Service(_, action) => action.progress(),
            Self::Process(..) => tr("Ending\u{2026}"),
        }
    }

    /// For the log: a command line may hold a password.
    fn subject(&self) -> String {
        match self {
            Self::Container(id, _) => format!("container {}", id.as_str()),
            Self::Service(name, _) => format!("service {}", name.as_str()),
            Self::Process(id, _) => format!("process {}", id.pid),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Failure {
    target: Target,
    message: String,
    /// What a terminal can still do, where sudo asks for the password.
    needs_root: Option<Action>,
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
    services: Listing<Service>,
    processes: Listing<Process>,
    /// When `processes` was read, by the host's clock.
    process_clock: Option<Clock>,
    ports: Listing<OpenPort>,
    tmux: Listing<TmuxSession>,
    /// The engine answers this user only through sudo.
    is_sudo: bool,
    /// In the order they were asked for; the first one runs.
    actions: Vec<Action>,
    failures: Vec<Failure>,
    /// Goes to a terminal with sudo if it is still the same process.
    sudo_check: Option<(ProcessId, Signal)>,
}

impl HostData {
    /// Gives when to read again.
    fn take_processes(&mut self, source: ProcessSource, answer: Answer) -> Duration {
        let before = match &answer {
            Ok(_) => std::mem::take(&mut self.processes.rows),
            Err(_) => Vec::new(),
        };
        let clock = &mut self.process_clock;
        let mut is_measured = true;
        self.processes.take(answer, |output| {
            let mut snapshot = host_tools::processes::read_processes(source, output)?;
            let before = clock.map(|clock| (before.as_slice(), clock));
            is_measured = host_tools::processes::measure(&mut snapshot, before);
            *clock = snapshot.clock;
            Ok(snapshot.processes)
        });
        if is_measured {
            REFRESH
        } else {
            SECOND_READING
        }
    }
}

enum Work {
    Probe,
    List(Tool),
    Act(Action),
    CheckForSudo(ProcessId, Signal),
}

struct Job {
    connection: SshConnection,
    generation: u64,
    engine: Engine,
    process_source: ProcessSource,
    is_sudo: bool,
    work: Work,
}

pub(crate) struct ServerTools {
    session: WeakEntity<ServerSession>,
    /// The first one the host has until the user picks another.
    picked: Option<Tool>,
    host: HostData,
    menu: Option<(Target, Point<Pixels>)>,
    /// For the services and the processes. Made in the first render.
    filter: Option<Entity<InputState>>,
    process_order: ProcessOrder,
    last_rendered: Option<Instant>,
    /// Every job ends in a redraw, so no render since this means off screen.
    last_settled: Option<Instant>,
    /// Nothing is read until the next render or click.
    is_paused: bool,
    /// The command palette asks what the host has, also while this is off screen.
    is_probe_wanted: bool,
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
            filter: None,
            process_order: ProcessOrder::Cpu,
            last_rendered: None,
            last_settled: None,
            is_paused: true,
            is_probe_wanted: false,
            wake,
            _poll_task: poll_task,
        }
    }

    fn wake(&mut self) {
        self.is_paused = false;
        self.wake.unbounded_send(()).ok();
    }

    /// Asks the host for its tools if nobody did yet; observers hear of the answer.
    pub(crate) fn look_for_programs(&mut self) {
        if !self.host.is_probed {
            self.is_probe_wanted = true;
            self.wake();
        }
    }

    pub(crate) fn programs(&self) -> Programs {
        self.host.programs.unwrap_or_default()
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
            process_source: programs.process_source.unwrap_or(ProcessSource::Linux),
            is_sudo: self.host.is_sudo,
            work,
        })
    }

    fn next_work(&self) -> Option<Work> {
        if let Some(action) = self.host.actions.first() {
            return Some(Work::Act(action.clone()));
        }
        if let Some((id, signal)) = &self.host.sudo_check {
            return Some(Work::CheckForSudo(id.clone(), *signal));
        }
        let is_on_screen = self.is_on_screen();
        if !self.host.is_probed && (is_on_screen || self.is_probe_wanted) {
            return Some(Work::Probe);
        }
        if !is_on_screen {
            return None;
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
        if matches!(job.work, Work::Probe) {
            self.is_probe_wanted = false;
        }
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
                host.containers.take(answer, |output| {
                    containers::read_containers(engine, used_sudo, output)
                });
                if host.is_sudo {
                    return SUDO_REFRESH;
                }
            }
            Work::List(Tool::Services) => {
                host.services
                    .take(answer, host_tools::services::read_services);
            }
            Work::List(Tool::Processes) => {
                return host.take_processes(job.process_source, answer);
            }
            Work::List(Tool::Ports) => host.ports.take(answer, host_tools::ports::read_ports),
            Work::List(Tool::Tmux) => host.tmux.take(answer, host_tools::tmux::read_sessions),
            Work::Act(action) => {
                if !host.actions.is_empty() {
                    host.actions.remove(0);
                }
                if let Some(failure) = action_failure(&action, engine, used_sudo, answer) {
                    let (subject, message) = (action.subject(), &failure.message);
                    tracing::warn!(subject, message, "action failed");
                    host.failures.push(failure);
                }
                return match action {
                    Action::Process(..) => TIME_TO_END,
                    _ => Duration::ZERO,
                };
            }
            Work::CheckForSudo(id, signal) => {
                host.sudo_check = None;
                let command = signal.command(&id);
                match action_failure(&Action::Process(id, signal), engine, false, answer) {
                    Some(failure) => host.failures.push(failure),
                    None => self.open_terminal(&format!("sudo {command}"), command, cx),
                }
                return TIME_TO_END;
            }
        }
        REFRESH
    }

    pub(super) fn pick(&mut self, tool: Tool, cx: &mut Context<Self>) {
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

    fn busy_action(&self, target: &Target) -> Option<&Action> {
        let mut actions = self.host.actions.iter();
        actions.find(|action| action.target() == *target)
    }

    fn run_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let target = action.target();
        if self.busy_action(&target).is_some() {
            return;
        }
        self.forget_failure(&target);
        self.host.actions.push(action);
        self.wake();
        cx.notify();
    }

    fn forget_failure(&mut self, target: &Target) {
        self.host
            .failures
            .retain(|failure| failure.target != *target);
    }

    fn confirm_action(
        &self,
        question: Question,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.host.generation;
        let this = cx.weak_entity();
        confirm_dialog::ask(question, window, cx, move |_, cx| {
            this.update(cx, |this, cx| {
                // A reconnect while the question was open asked for a new look.
                if this.host.generation == generation {
                    this.run_action(action.clone(), cx);
                }
            })
            .ok();
        });
    }

    /// In a terminal, where sudo can ask for the password.
    fn run_with_sudo(&mut self, action: Action, cx: &mut Context<Self>) {
        self.forget_failure(&action.target());
        match action {
            Action::Service(name, action) => {
                let command = format!("sudo {}", action.command(&name));
                self.open_terminal(&command, name.label().to_string(), cx);
            }
            Action::Process(id, signal) => {
                self.host.sudo_check = Some((id, signal));
                self.wake();
            }
            // The engine works through sudo or not at all.
            Action::Container(..) => {}
        }
        cx.notify();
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

    fn render_picker(&self, programs: Programs, cx: &Context<Self>) -> Div {
        let current = self.tool();
        let options = programs.tools().into_iter().map(|tool| {
            let (id, label) = match tool {
                Tool::Docker => ("server-tool-docker", self.engine().label()),
                Tool::Services => ("server-tool-services", tr("Services")),
                Tool::Processes => ("server-tool-processes", tr("Processes")),
                Tool::Ports => ("server-tool-ports", tr("Ports")),
                Tool::Tmux => ("server-tool-tmux", "tmux"),
            };
            segment(id, label, current == Some(tool), cx)
                // As wide as its label, so a narrow panel gets two lines.
                .flex_auto()
                .px(rems_from_px(5.))
                .on_click(cx.listener(move |this, _, _, cx| this.pick(tool, cx)))
        });
        h_flex()
            .gap(rems_from_px(6.))
            .child(segments().flex_wrap().children(options))
            .child(
                row_button(
                    "server-tools-refresh",
                    "icons/rotate-cw.svg",
                    tr("Refresh"),
                    cx,
                )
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
                controls::quiet_button("server-tools-retry", tr("Try again"))
                    .on_click(cx.listener(|this, _, _, cx| this.start_over(cx))),
            )
            .into_any_element()
    }

    /// The one field above the services and the processes.
    fn render_filter(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let input = self.filter.as_ref()?;
        Some(
            controls::filter_field(input, window, cx)
                .w_auto()
                .flex_1()
                .min_w_0(),
        )
    }

    fn filter_text(&self, cx: &Context<Self>) -> String {
        let input = self.filter.as_ref();
        input
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn make_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            InputState::new(window, cx).tr_placeholder(key!("Filter\u{2026}"), window, cx)
        });
        cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.filter = Some(input);
    }

    /// Opens the menu on a right click, and shows the buttons in `group` while
    /// the mouse is over it.
    fn target_row(&self, id: SharedString, target: Target, cx: &Context<Self>) -> Stateful<Div> {
        tool_row(id.clone()).group(id).on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                this.menu = Some((target.clone(), event.position));
                cx.notify();
            }),
        )
    }

    fn more_button(
        &self,
        target: Target,
        group: SharedString,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        hover_button("more", "icons/ellipsis.svg", tr("More"), group, cx).on_click(cx.listener(
            move |this, event: &gpui::ClickEvent, _, cx| {
                this.menu = Some((target.clone(), event.position()));
                cx.notify();
            },
        ))
    }

    /// A menu item that does something with the row it was opened on.
    fn menu_item<T: Clone + 'static>(
        &self,
        id: &'static str,
        label: &'static str,
        row: &T,
        cx: &Context<Self>,
        run: impl Fn(&mut Self, &T, &mut Window, &mut Context<Self>) + 'static,
    ) -> ContextMenuItem {
        let this = cx.weak_entity();
        let row = row.clone();
        ContextMenuItem::new(id, label, move |_, window, cx| {
            this.update(cx, |this, cx| {
                this.menu = None;
                run(this, &row, window, cx);
                cx.notify();
            })
            .ok();
        })
    }

    fn render_menu(
        &self,
        id: &'static str,
        position: Point<Pixels>,
        items: Vec<ContextMenuItem>,
        cx: &Context<Self>,
    ) -> AnyElement {
        ContextMenu::new(
            id,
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

    /// The row, and under it what went wrong with its last action.
    fn with_failure(&self, row: Stateful<Div>, target: &Target, cx: &Context<Self>) -> AnyElement {
        let mut failures = self.host.failures.iter();
        let failure = failures.find(|failure| failure.target == *target);
        v_flex()
            .child(row)
            .children(failure.map(|failure| {
                v_flex()
                    .px(rems_from_px(8.))
                    .pb(rems_from_px(6.))
                    .gap(rems_from_px(6.))
                    .items_start()
                    .text_size(rems_from_px(12.))
                    .text_color(cx.theme().danger)
                    .child(
                        h_flex()
                            .w_full()
                            .gap(rems_from_px(4.))
                            .items_start()
                            .child(div().flex_1().min_w_0().child(failure.message.clone()))
                            .child(self.dismiss_button(target, cx)),
                    )
                    .children(failure.needs_root.clone().map(|action| {
                        let id: SharedString = format!("sudo-{}", action.subject()).into();
                        controls::quiet_button(id, tr("Run with sudo"))
                            .tooltip(tr("Opens a terminal, where sudo can ask for the password"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_with_sudo(action.clone(), cx)
                            }))
                    }))
            }))
            .into_any_element()
    }

    fn dismiss_button(&self, target: &Target, cx: &Context<Self>) -> Stateful<Div> {
        let target = target.clone();
        row_button("dismiss-failure", "icons/x.svg", tr("Dismiss"), cx).on_click(cx.listener(
            move |this, _, _, cx| {
                this.forget_failure(&target);
                cx.notify();
            },
        ))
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
                children.push(note(tr("Reading the server\u{2026}")).into_any_element())
            }
            None if listing.rows.is_empty() => children.push(note(empty).into_any_element()),
            None => {}
        }
        children.extend(rows);
        if listing.is_cut {
            let text = tr("The list is too long to show in full.");
            children.push(note(text).into_any_element());
        }
        children
    }

    fn render_content(&self, window: &Window, cx: &Context<Self>) -> Vec<AnyElement> {
        let is_connected = self
            .session
            .upgrade()
            .is_some_and(|session| session.read(cx).is_connected());
        if !is_connected {
            return vec![note(tr("Not connected.")).into_any_element()];
        }
        if let Some(error) = &self.host.probe_error {
            return vec![self.render_error(error, cx)];
        }
        let Some(programs) = self.host.programs else {
            return vec![note(tr("Looking for tools\u{2026}")).into_any_element()];
        };
        let Some(tool) = self.tool() else {
            let nothing = ToolError::new(
                tr("Nothing to show here. This tab lists containers, systemd services, processes, \
                 open ports and tmux sessions, and this host has none it can read."),
                None,
            );
            return vec![self.render_error(&nothing, cx)];
        };
        let list = match tool {
            Tool::Docker => self.render_containers(cx),
            Tool::Services => self.render_services(window, cx),
            Tool::Processes => self.render_processes(window, cx),
            Tool::Ports => self.render_ports(cx),
            Tool::Tmux => self.render_tmux(cx),
        };
        vec![
            self.render_picker(programs, cx).into_any_element(),
            v_flex()
                .gap(rems_from_px(6.))
                .children(list)
                .into_any_element(),
        ]
    }
}

impl Render for ServerTools {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.filter.is_none() {
            self.make_filter(window, cx);
        }
        self.last_rendered = Some(Instant::now());
        if self.is_paused {
            self.wake();
        }
        v_flex()
            .w_full()
            .gap(rems_from_px(8.))
            .children(self.render_content(window, cx))
    }
}

impl Job {
    /// The answer, and whether it came through sudo.
    async fn run(&self) -> (Answer, bool) {
        let run = |script: &'static str| self.connection.run_script(script, None, LIST_LIMIT);
        match &self.work {
            Work::Probe => (run(host_tools::PROBE_SCRIPT).await, false),
            Work::List(Tool::Services) => (run(host_tools::services::LIST_SCRIPT).await, false),
            Work::List(Tool::Processes) => (run(self.process_source.list_script()).await, false),
            Work::List(Tool::Ports) => (run(host_tools::ports::LIST_SCRIPT).await, false),
            Work::List(Tool::Tmux) => (run(host_tools::tmux::LIST_SCRIPT).await, false),
            Work::List(Tool::Docker) => {
                let command = host_tools::containers::list_command(self.engine);
                self.run_engine(&command, LIST_LIMIT).await
            }
            Work::Act(Action::Container(id, action)) => {
                let command = action.command(self.engine, id);
                self.run_engine(&command, ACTION_LIMIT).await
            }
            Work::Act(Action::Service(name, action)) => {
                let command = action.command(name);
                let as_root = host_tools::with_sudo(&command);
                self.run_or_sudo(&command, &as_root, host_tools::services::is_refused)
                    .await
            }
            Work::Act(Action::Process(id, signal)) => {
                use host_tools::processes::{is_refused, signal_script};
                let command = signal.command(id);
                let as_root = signal_script(id, &host_tools::with_sudo(&command));
                self.run_or_sudo(&signal_script(id, &command), &as_root, is_refused)
                    .await
            }
            Work::CheckForSudo(id, _) => {
                let script = host_tools::processes::check_script(id);
                let answer = self.connection.run_script(&script, None, LIST_LIMIT).await;
                (answer, false)
            }
        }
    }

    /// Only a refusal is tried again: anything else may have done its work.
    async fn run_or_sudo(
        &self,
        script: &str,
        as_root: &str,
        is_refused: fn(&CommandOutput) -> bool,
    ) -> (Answer, bool) {
        let answer = self.connection.run_script(script, None, ACTION_LIMIT).await;
        if !matches!(&answer, Ok(output) if is_refused(output)) {
            return (answer, false);
        }
        let answer = self
            .connection
            .run_script(as_root, None, ACTION_LIMIT)
            .await;
        (answer, true)
    }

    /// As the user first; sudo only when the engine refused the user.
    async fn run_engine(&self, command: &str, limit: Duration) -> (Answer, bool) {
        if !self.is_sudo {
            let answer = self.connection.run_script(command, None, limit).await;
            if !matches!(&answer, Ok(output) if host_tools::containers::is_permission_error(output))
            {
                return (answer, false);
            }
        }
        let command = host_tools::with_sudo(command);
        let answer = self.connection.run_script(&command, None, limit).await;
        (answer, true)
    }
}

fn read_programs(answer: Answer) -> Result<Programs, ToolError> {
    let output = answer?;
    if !output.is_success() {
        return Err(ToolError::new(
            tr("The host could not run a shell script."),
            Some(host_tools::host_message(&output)),
        ));
    }
    Ok(host_tools::parse_programs(&output.stdout))
}

/// `None` when it worked.
fn action_failure(
    action: &Action,
    engine: Engine,
    used_sudo: bool,
    answer: Answer,
) -> Option<Failure> {
    let failure = |message: String| Failure {
        target: action.target(),
        message,
        needs_root: None,
    };
    let mut output = match answer {
        Ok(output) => output,
        Err(CommandError::TimedOut) => {
            let seconds = ACTION_LIMIT.as_secs();
            return Some(failure(trf!(
                "No answer after {seconds} seconds. It may still be going on.",
                seconds = seconds
            )));
        }
        Err(error) => return Some(failure(ToolError::from(error).title)),
    };
    if output.is_success() {
        return None;
    }
    let is_refused = match action {
        Action::Container(..) => {
            let error = host_tools::containers::failure(engine, used_sudo, &output);
            return Some(failure(match error.detail {
                Some(detail) if !error.is_permission => detail,
                _ => error.title,
            }));
        }
        Action::Service(..) => host_tools::services::is_refused(&output),
        Action::Process(..) => host_tools::processes::is_refused(&output),
    };
    // sudo warns about this and then goes on with the command.
    let lines = output.stderr.lines();
    let said: Vec<_> = lines
        .filter(|line| !line.contains("unable to resolve host"))
        .collect();
    output.stderr = said.join("\n");
    if used_sudo && host_tools::is_sudo_missing(&output) {
        let message = tr("This needs root, and this host has no sudo.");
        return Some(failure(message.to_string()));
    }
    if is_refused || (used_sudo && host_tools::is_sudo_refused(&output)) {
        return Some(Failure {
            needs_root: Some(action.clone()),
            ..failure(tr("This needs root.").to_string())
        });
    }
    Some(failure(host_tools::host_message(&output)))
}

/// Shown while the mouse is over `group`; the rest is in the menu.
fn hover_button(
    id: &'static str,
    icon: &'static str,
    tip: &'static str,
    group: SharedString,
    cx: &gpui::App,
) -> Stateful<Div> {
    row_button(id, icon, tip, cx)
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .focus_visible(|s| s.opacity(1.).border_1().border_color(theme::focus_ring()))
}

fn status_dot(color: Hsla) -> Div {
    div()
        .flex_none()
        .mr(rems_from_px(4.))
        .size(rems_from_px(7.))
        .rounded_full()
        .bg(color)
}

/// The rows on one card, or nothing where there are none.
fn listed(rows: Vec<AnyElement>) -> Option<AnyElement> {
    (!rows.is_empty()).then(|| row_card(rows).into_any_element())
}

/// What stands under `count` rows that passed the filter, or in their place.
fn filter_note(count: usize, is_list_empty: bool) -> Option<AnyElement> {
    let text = match count {
        0 if !is_list_empty => tr("Nothing matches the filter."),
        count if count > ROW_LIMIT => tr("Showing the first 200. Type to find others."),
        _ => return None,
    };
    Some(note(text).into_any_element())
}

fn group_title(text: String) -> Div {
    div()
        .pt(rems_from_px(8.))
        .truncate()
        .text_size(rems_from_px(12.))
        .font_semibold()
        .text_color(theme::muted_gray())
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
                        .text_size(rems_from_px(13.))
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
            filter: None,
            process_order: ProcessOrder::Cpu,
            last_rendered: Some(now),
            last_settled: Some(now),
            is_paused: false,
            is_probe_wanted: false,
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
        let id = host_tools::containers::parse_containers(line)[0].id.clone();
        let restart = Action::Container(id, ContainerAction::Restart);
        tools.host.actions.push(restart.clone());
        assert!(matches!(tools.next_work(), Some(Work::Act(action)) if action == restart));
    }

    #[test]
    fn the_palette_learns_the_tools_of_a_host_whose_panel_is_hidden() {
        let mut tools = tools_on_screen();
        tools.last_rendered = None;
        tools.host.is_probed = false;
        assert!(tools.next_work().is_none());
        tools.look_for_programs();
        assert!(matches!(tools.next_work(), Some(Work::Probe)));
        // The answer is enough: no list is read for a panel out of sight.
        tools.host.is_probed = true;
        assert!(tools.next_work().is_none());
    }

    #[test]
    fn a_refused_user_is_not_tried_again_by_itself() {
        let mut tools = tools_on_screen();
        let refused = output("", "sudo: a password is required", Some(1));
        tools.host.containers.take(Ok(refused), |output| {
            containers::read_containers(Engine::Docker, true, output)
        });
        assert!(tools.next_work().is_none());
        tools.picked = Some(Tool::Ports);
        assert!(tools.next_work().is_some());
    }

    #[test]
    fn a_cut_container_list_shows_what_came() {
        let line = r#"{"ID":"a6806db8d278","Names":"web","State":"running"}"#;
        let cut = output(&format!("{line}\n{{\"ID\":\"b6"), "", None);
        let rows = containers::read_containers(Engine::Docker, false, &cut).unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn a_failed_action_says_why() {
        let line = r#"{"ID":"a6806db8d278","Names":"web","State":"running"}"#;
        let id = host_tools::containers::parse_containers(line)[0].id.clone();
        let action = Action::Container(id, ContainerAction::Stop);
        let failure = |answer| {
            let failure = action_failure(&action, Engine::Docker, true, answer)?;
            assert_eq!(failure.needs_root, None);
            Some(failure.message)
        };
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

    fn service_action() -> Action {
        let listed = output("web.service loaded failed failed Web\n", "", Some(0));
        let services = host_tools::services::read_services(&listed).unwrap();
        Action::Service(services[0].name.clone(), ServiceAction::Start)
    }

    #[test]
    fn sudo_in_a_terminal_is_offered_for_a_refusal_only() {
        let action = service_action();
        let failure = |used_sudo, stderr: &str| {
            let answer = Ok(output("", stderr, Some(1)));
            action_failure(&action, Engine::Docker, used_sudo, answer).unwrap()
        };
        let refused = failure(true, "sudo: a password is required\n");
        assert_eq!(refused.message, "This needs root.");
        assert_eq!(refused.needs_root, Some(action.clone()));

        let no_sudo = failure(true, "sh: 1: sudo: not found\n");
        assert_eq!(
            no_sudo.message,
            "This needs root, and this host has no sudo."
        );
        assert_eq!(no_sudo.needs_root, None);

        let broken = "Job for web.service failed because the control process exited.";
        for (used_sudo, stderr) in [
            (false, broken.to_string()),
            (true, format!("sudo: unable to resolve host web\n{broken}")),
        ] {
            let failed = failure(used_sudo, &stderr);
            assert_eq!(failed.message, broken);
            assert_eq!(failed.needs_root, None);
        }
    }

    #[test]
    fn a_first_look_at_the_processes_is_soon_followed_by_another() {
        let answer = |uptime: u32, ticks: u32| {
            let numbers = "0 -1 0 1 0 0 0";
            let stat = format!("5 (web) S 1 1 1 {numbers} {ticks} 0 0 0 20 0 1 0 40 9 2 0");
            let text = format!("100\n4096\n9\n@stat\n{uptime}.00 1.00\n{stat}\n");
            Ok(output(&text, "", Some(0)))
        };
        let mut host = HostData::default();
        let linux = ProcessSource::Linux;
        assert_eq!(host.take_processes(linux, answer(10, 100)), SECOND_READING);
        assert_eq!(host.processes.rows[0].cpu, None);
        assert_eq!(host.take_processes(linux, answer(11, 150)), REFRESH);
        assert_eq!(host.processes.rows[0].cpu, Some(50));
        // A slow host keeps its rows, and they still serve the next reading.
        host.take_processes(linux, Err(CommandError::TimedOut));
        assert_eq!(host.processes.rows.len(), 1);
        assert_eq!(host.take_processes(linux, answer(16, 200)), REFRESH);
        assert_eq!(host.processes.rows[0].cpu, Some(10));
    }

    #[test]
    fn a_long_list_says_how_to_find_the_rest() {
        assert!(filter_note(ROW_LIMIT, false).is_none());
        assert!(filter_note(ROW_LIMIT + 1, false).is_some());
        assert!(filter_note(0, false).is_some());
        assert!(filter_note(0, true).is_none());
    }
}
