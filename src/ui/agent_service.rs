//! Decides about the calls of coding agents and carries them out. The bridge and the socket
//! only bring them here (see [`crate::mcp`]); the vault holds the permissions.
//!
//! Everything a call can hold on to is in [`AgentSession`], so locking the vault is dropping
//! it: calls are cut off, questions and grants are gone, and own connections close.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flint_core::remote_command::CommandError;
use flint_core::route;
use flint_core::vault::AgentPermission;
use futures::channel::oneshot;
use futures::future::{select, Either, Shared};
use futures::{pin_mut, FutureExt as _};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, Global, SystemNotification,
    Task, WeakEntity,
};
use uuid::Uuid;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::mcp::calls::{self, Action, Call};
use crate::mcp::escape::{shortened, visible_line};
use crate::mcp::gate::{Choice, Decision, Grants, Question, Questions, Target};
use crate::mcp::server::{Incoming, Server};
use crate::mcp::{self, Answer};
use crate::ssh::{SshConnection, SshConnectionEvent};
use crate::ui::app_view::AppView;
use crate::ui::{hidden_hosts, host_color, VaultState};
use crate::vault::{VaultError, VaultManager};

const ANSWER_LIMIT: Duration = Duration::from_secs(5 * 60);
const CONNECT_LIMIT: Duration = Duration::from_secs(60);
const FILE_LIMIT: Duration = Duration::from_secs(60);
const READ_TOO_LATE: &str = "The host did not finish within a minute.";
const WRITE_TOO_LATE: &str = "The host did not finish within a minute, and flint stopped waiting. \
     The file may still be written, in full or in part. Read it before you write it again.";
/// How long an own connection waits for the next call.
const IDLE_LIMIT: Duration = Duration::from_secs(5 * 60);
const MAX_LOG: usize = 200;
const MAX_LOG_TEXT: usize = 300;

const LOCKED: &str = "Flint is locked. Ask the user to unlock it, then try again.";
const TURNED_OFF: &str = "AI agents are turned off in flint. The user can turn them on in \
    Settings > AI agents.";
/// The same for a host that is off and for one that does not exist.
const NO_HOST: &str = "No host with this id is open to AI agents. Call list_hosts for the \
    ones that are. The user can add one in flint, in Settings > AI agents.";
const DENIED: &str = "The user did not allow this call.";
const NOBODY_ANSWERED: &str = "The user did not answer the question in flint within 5 minutes.";
const TOO_MANY_QUESTIONS: &str = "Too many calls wait for the user's answer in flint already.";
const CHANGED: &str = "The host was changed in flint while this call waited. Try again.";
const OPEN_FIRST: &str = "Open this host in flint first: signing in needs the user.";
const NOT_CONNECTED: &str = "Could not connect to this host. The user can open it in flint to \
    see why.";
const CONNECTION_LOST: &str = "The connection to the host ended. If a command had started, it \
    may still run.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Waiting,
    Running,
    Done(Option<u32>),
    Failed,
    Denied,
    /// Cancelled by the agent, or cut off from here.
    Stopped,
}

/// One line of "Last calls". In memory only.
pub struct LogEntry {
    call: u64,
    /// Unix seconds.
    pub at: u64,
    pub host: String,
    pub tool: &'static str,
    pub subject: String,
    pub outcome: Outcome,
}

struct Running {
    host: Uuid,
    task: Task<()>,
}

type Connecting = Shared<Task<Result<SshConnection, &'static str>>>;

/// Made for agents, for a host without an open tab.
struct OwnConnection {
    target: Target,
    connecting: Connecting,
    closing: Option<Task<()>>,
}

impl OwnConnection {
    fn is_usable(&self) -> bool {
        match self.connecting.peek() {
            None => true,
            Some(Ok(connection)) => !connection.is_closed(),
            Some(Err(_)) => false,
        }
    }
}

/// From one unlock to the next lock.
#[derive(Default)]
struct AgentSession {
    grants: Grants,
    questions: Questions,
    running: HashMap<u64, Running>,
    connections: HashMap<Uuid, OwnConnection>,
    log: VecDeque<LogEntry>,
}

impl AgentSession {
    fn set_outcome(&mut self, call: u64, outcome: Outcome) {
        // From the end: a call that is not over is among the newest.
        if let Some(entry) = self.log.iter_mut().rev().find(|entry| entry.call == call) {
            entry.outcome = outcome;
        }
    }

    fn note(&mut self, entry: LogEntry) {
        if self.log.len() >= MAX_LOG {
            self.log.pop_front();
        }
        self.log.push_back(entry);
    }

    /// Ends everything agents have going on this host.
    fn cut_off(&mut self, host: Uuid) {
        self.grants.forget(host);
        self.connections.remove(&host);
        let calls: Vec<u64> = self
            .running
            .iter()
            .filter(|(_, running)| running.host == host)
            .map(|(call, _)| *call)
            .collect();
        for call in calls {
            self.running.remove(&call);
            self.questions.remove(call);
            self.set_outcome(call, Outcome::Stopped);
        }
    }
}

/// How a call ended, for the log and for the agent.
type Ended = (Outcome, Answer);

fn refused(outcome: Outcome, text: impl Into<String>) -> Ended {
    (outcome, Answer::error(text))
}

pub struct AgentService {
    vault_state: Entity<VaultState>,
    app_view: Option<(WeakEntity<AppView>, AnyWindowHandle)>,
    server: Option<Server>,
    /// Why the socket could not be opened.
    pub server_error: Option<String>,
    incoming: Option<Task<()>>,
    was_unlocked: bool,
    session: AgentSession,
    last_call: u64,
}

struct GlobalAgentService(Entity<AgentService>);

impl Global for GlobalAgentService {}

impl AgentService {
    pub fn install(vault_state: Entity<VaultState>, cx: &mut App) {
        let service = cx.new(|cx| Self::new(vault_state, cx));
        cx.set_global(GlobalAgentService(service));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalAgentService>().0.clone()
    }

    fn new(vault_state: Entity<VaultState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&vault_state, |this, _, cx| this.follow_vault(cx))
            .detach();
        cx.on_app_quit(|this, _| {
            this.stop();
            this.session = AgentSession::default();
            async {}
        })
        .detach();
        Self {
            vault_state,
            app_view: None,
            server: None,
            server_error: None,
            incoming: None,
            was_unlocked: false,
            session: AgentSession::default(),
            last_call: 0,
        }
    }

    /// The view whose tabs lend their connections, and the window that shows the questions.
    pub fn attach(&mut self, app_view: WeakEntity<AppView>, window: AnyWindowHandle) {
        self.app_view = Some((app_view, window));
    }

    pub fn question(&self) -> Option<&Question> {
        self.session.questions.first()
    }

    pub fn questions_behind(&self) -> usize {
        self.session.questions.len().saturating_sub(1)
    }

    pub fn answer(&mut self, call: u64, choice: Choice, cx: &mut Context<Self>) {
        let session = &mut self.session;
        session.questions.answer(call, choice, &mut session.grants);
        cx.notify();
    }

    /// The newest first.
    pub fn log(&self) -> impl Iterator<Item = &LogEntry> {
        self.session.log.iter().rev()
    }

    pub fn has_grant(&self, host: Uuid) -> bool {
        self.session.grants.has(host)
    }

    /// The main switch. Off closes the socket and ends every call.
    pub fn set_on(&mut self, is_on: bool, cx: &mut Context<Self>) -> Result<(), VaultError> {
        self.change_vault(cx, |vault| vault.set_agent_access_on(is_on))?;
        self.server_error = None;
        self.follow_vault(cx);
        Ok(())
    }

    pub fn set_permission(
        &mut self,
        host: Uuid,
        permission: AgentPermission,
        cx: &mut Context<Self>,
    ) -> Result<(), VaultError> {
        self.change_vault(cx, |vault| vault.set_agent_permission(host, permission))?;
        if permission != AgentPermission::Allow {
            self.session.cut_off(host);
        }
        cx.notify();
        Ok(())
    }

    fn change_vault(
        &self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut VaultManager) -> Result<(), VaultError>,
    ) -> Result<(), VaultError> {
        self.vault_state.update(cx, |vault_state, cx| {
            cx.notify();
            vault_state.manager_mut().map_or(Ok(()), change)
        })
    }

    /// After an unlock, a lock, and any change of the vault.
    fn follow_vault(&mut self, cx: &mut Context<Self>) {
        let is_on = self
            .vault_state
            .read(cx)
            .manager()
            .map(VaultManager::is_agent_access_on);
        let is_unlocked = is_on.is_some();
        if self.was_unlocked != is_unlocked {
            self.was_unlocked = is_unlocked;
            self.server_error = None;
            self.session = AgentSession::default();
            cx.notify();
        }
        match is_on {
            Some(true) if self.server.is_none() && self.server_error.is_none() => self.start(cx),
            Some(false) if self.server.is_some() => {
                self.stop();
                let log = std::mem::take(&mut self.session.log);
                self.session = AgentSession::default();
                self.session.log = log;
                for entry in &mut self.session.log {
                    if matches!(entry.outcome, Outcome::Waiting | Outcome::Running) {
                        entry.outcome = Outcome::Stopped;
                    }
                }
                cx.notify();
            }
            // Locked: the socket stays, and tells agents to ask for an unlock.
            _ => {}
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = mcp::socket_dir() else {
            self.server_error = Some(tr("The folder of the app's data was not found.").to_string());
            cx.notify();
            return;
        };
        let (calls, incoming) = async_channel::bounded(1);
        match Server::start(&dir, calls) {
            Ok(server) => {
                tracing::info!("serving coding agents");
                self.server = Some(server);
                self.incoming = Some(cx.spawn(async move |this, cx| {
                    while let Ok(call) = incoming.recv().await {
                        if this.update(cx, |this, cx| this.take_in(call, cx)).is_err() {
                            return;
                        }
                    }
                }));
            }
            Err(error) => {
                tracing::error!(%error, "could not open the socket for coding agents");
                self.server_error = Some(tr_error(&error));
            }
        }
        cx.notify();
    }

    fn stop(&mut self) {
        self.incoming = None;
        if self.server.take().is_some() {
            tracing::info!("no longer serving coding agents");
        }
    }

    fn take_in(&mut self, incoming: Incoming, cx: &mut Context<Self>) {
        let Incoming {
            tool,
            arguments,
            client,
            reply,
        } = incoming;
        let answer = match (self.vault_state.read(cx).manager(), self.is_window_open()) {
            (None, _) | (_, false) => Answer::error(LOCKED),
            (Some(vault), _) if !vault.is_agent_access_on() => Answer::error(TURNED_OFF),
            _ => match Call::parse(&tool, arguments) {
                Err(error) => Answer::error(error),
                Ok(Call::ListHosts) => {
                    self.log_call("", "list_hosts", "", Outcome::Done(None));
                    cx.notify();
                    Answer::ok(self.host_list(cx))
                }
                Ok(Call::OnHost(host, action)) => {
                    self.begin(host, action, client, reply, cx);
                    return;
                }
            },
        };
        let _ = reply.send(answer);
    }

    /// Without the main window nobody can see a question or lock the vault.
    fn is_window_open(&self) -> bool {
        let view = self.app_view.as_ref().map(|(view, _)| view.upgrade());
        view.flatten().is_some()
    }

    fn log_call(&mut self, host: &str, tool: &'static str, subject: &str, outcome: Outcome) -> u64 {
        self.last_call += 1;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        self.session.note(LogEntry {
            call: self.last_call,
            at: now.unwrap_or_default().as_secs(),
            host: visible_line(host),
            tool,
            subject: shortened(&visible_line(subject), MAX_LOG_TEXT),
            outcome,
        });
        self.last_call
    }

    fn begin(
        &mut self,
        host: Uuid,
        action: Action,
        client: String,
        mut reply: tokio::sync::oneshot::Sender<Answer>,
        cx: &mut Context<Self>,
    ) {
        // Its name is not given away, but the user's own log may hold it.
        let vault = self.vault_state.read(cx).manager();
        let entry = vault.and_then(|vault| vault.get_entry(host).ok());
        let label = entry.map_or(tr("Unknown host").to_string(), |entry| entry.label.clone());
        let call = self.log_call(&label, action.tool(), action.subject(), Outcome::Running);
        let task = cx.spawn(async move |this, cx| {
            let ended = {
                let work = carry_out(&this, call, host, &action, client, cx);
                let gone = reply.closed();
                pin_mut!(work, gone);
                match select(work, gone).await {
                    Either::Left((ended, _)) => Some(ended),
                    Either::Right(_) => None,
                }
            };
            let (outcome, answer) = match ended {
                Some((outcome, answer)) => (outcome, Some(answer)),
                None => (Outcome::Stopped, None),
            };
            if let Some(answer) = answer {
                let _ = reply.send(answer);
            }
            this.update(cx, |this, cx| this.finish(call, host, outcome, cx))
                .ok();
        });
        self.session.running.insert(call, Running { host, task });
        cx.notify();
    }

    fn finish(&mut self, call: u64, host: Uuid, outcome: Outcome, cx: &mut Context<Self>) {
        self.session.questions.remove(call);
        self.session.set_outcome(call, outcome);
        if let Some(running) = self.session.running.remove(&call) {
            // This is that task; dropping it here would cancel it under its own feet.
            running.task.detach();
        }
        let is_idle = !self
            .session
            .running
            .values()
            .any(|other| other.host == host);
        if let Some(own) = self.session.connections.get_mut(&host).filter(|_| is_idle) {
            own.closing = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(IDLE_LIMIT).await;
                this.update(cx, |this, _| this.session.connections.remove(&host))
                    .ok();
            }));
        }
        cx.notify();
    }

    /// `None` for a host that is off, unknown, or just deleted.
    fn open_host(&self, host: Uuid, cx: &App) -> Option<(AgentPermission, Target)> {
        let vault = self.vault_state.read(cx).manager()?;
        let permission = vault.agent_permission(host);
        if permission == AgentPermission::Off || hidden_hosts::is_hidden(host, cx) {
            return None;
        }
        let entry = vault.get_entry(host).ok()?;
        Some((permission, Target::of(vault, &entry)))
    }

    /// The machine the call may go to, and the answer to wait for when the user is asked.
    fn authorize(
        &mut self,
        call: u64,
        host: Uuid,
        action: &Action,
        client: String,
        cx: &mut Context<Self>,
    ) -> Result<(Target, Option<oneshot::Receiver<bool>>), Ended> {
        let open = self.open_host(host, cx);
        let (permission, target) = open.ok_or_else(|| refused(Outcome::Denied, NO_HOST))?;
        match self.session.grants.decide(permission, &target) {
            Decision::Refuse => return Err(refused(Outcome::Denied, NO_HOST)),
            Decision::Run => return Ok((target, None)),
            Decision::Ask => {}
        }
        let vault = self.vault_state.read(cx).manager();
        let entry = |id| vault.and_then(|vault| vault.get_entry(id).ok());
        let jump = entry(host).and_then(|target| entry(target.jump_host?));
        let question = Question {
            call,
            target: target.clone(),
            label: entry(host).map(|entry| entry.label).unwrap_or_default(),
            jump: jump.map(|jump| jump.label),
            client,
            action: action.clone(),
        };
        let answered = self.session.questions.add(question);
        let answered = answered.ok_or_else(|| refused(Outcome::Denied, TOO_MANY_QUESTIONS))?;
        self.session.set_outcome(call, Outcome::Waiting);
        if self.session.questions.len() == 1 {
            self.notify_user(cx);
        }
        cx.notify();
        Ok((target, Some(answered)))
    }

    /// Says nothing about the call: notifications show on a locked screen.
    fn notify_user(&self, cx: &mut Context<Self>) {
        let Some((_, window)) = self.app_view else {
            return;
        };
        // Later: the window may be in the middle of an update.
        cx.defer(move |cx| {
            let asked = window.update(cx, |_, window, _| {
                let is_away = !window.is_window_active();
                if is_away {
                    window.request_attention();
                }
                is_away
            });
            if asked.unwrap_or(false) {
                cx.show_system_notification(SystemNotification {
                    tag: "flint.agent".into(),
                    title: tr("An AI agent asks for permission").into(),
                    body: tr("Open flint to see what it wants to do.").into(),
                    actions: Vec::new(),
                });
            }
        });
    }

    /// After every wait: the user, or the team, may have changed something meanwhile.
    fn check_still_open(&self, target: &Target, cx: &App) -> Result<(), Ended> {
        match self.open_host(target.id, cx) {
            Some((_, now)) if now == *target => Ok(()),
            _ => Err(refused(Outcome::Failed, CHANGED)),
        }
    }

    /// The connection of the host's tab, or one without a tab.
    fn connect(&mut self, target: &Target, cx: &mut Context<Self>) -> Result<Connecting, Ended> {
        self.check_still_open(target, cx)?;
        if let Some(connection) = self.tab_connection(target, cx) {
            return Ok(Task::ready(Ok(connection)).shared());
        }
        if let Some(own) = self.session.connections.get_mut(&target.id) {
            if own.target == *target && own.is_usable() {
                own.closing = None;
                return Ok(own.connecting.clone());
            }
        }
        let route = self.route_to(target.id, cx)?;
        let connecting = cx
            .spawn(async move |_, cx| connect(route, cx).await)
            .shared();
        let own = OwnConnection {
            target: target.clone(),
            connecting: connecting.clone(),
            closing: None,
        };
        self.session.connections.insert(target.id, own);
        Ok(connecting)
    }

    fn tab_connection(&self, target: &Target, cx: &App) -> Option<SshConnection> {
        let app_view = self.app_view.as_ref()?.0.upgrade()?;
        let (info, connection) = app_view
            .read(cx)
            .open_connection(&target.id.to_string(), cx)?;
        (target.is_at(&info) && !connection.is_closed()).then_some(connection)
    }

    fn route_to(&self, host: Uuid, cx: &App) -> Result<crate::ssh::SshRoute, Ended> {
        let failed = |text| refused(Outcome::Failed, text);
        let vault = self.vault_state.read(cx).manager();
        let vault = vault.ok_or_else(|| failed(LOCKED))?;
        let entry = vault.get_entry(host).map_err(|_| failed(NO_HOST))?;
        let credential = route::target_credential(vault, &entry).map_err(|_| failed(OPEN_FIRST))?;
        let mut route =
            route::route_for(vault, &entry, credential).map_err(|_| failed(NOT_CONNECTED))?;
        // The agent's commands must not sign in elsewhere with the user's keys.
        route.target.forward_agent = false;
        route.target.forward_x11 = None;
        Ok(route)
    }

    fn host_list(&self, cx: &App) -> String {
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return "[]".to_string();
        };
        let colors = vault.entry_colors();
        let hosts: Vec<_> = vault
            .list_entries()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| {
                let (permission, target) = self.open_host(entry.id, cx)?;
                let decision = self.session.grants.decide(permission, &target);
                let color = colors.get(&entry.id).and_then(|ix| host_color::name(*ix));
                Some(serde_json::json!({
                    "id": entry.id,
                    "label": entry.label,
                    "group": entry.group_name,
                    "tags": entry.tag_names,
                    "os": entry.os,
                    "color": color,
                    "asks": decision == Decision::Ask,
                }))
            })
            .collect();
        serde_json::Value::from(hosts).to_string()
    }
}

async fn carry_out(
    this: &WeakEntity<AgentService>,
    call: u64,
    host: Uuid,
    action: &Action,
    client: String,
    cx: &mut AsyncApp,
) -> Ended {
    match allowed_connection(this, call, host, action, client, cx).await {
        Ok(connection) => perform(&connection, action, cx).await,
        Err(ended) => ended,
    }
}

/// The one way to a host: past the permission, and past the user when it says "ask".
async fn allowed_connection(
    this: &WeakEntity<AgentService>,
    call: u64,
    host: Uuid,
    action: &Action,
    client: String,
    cx: &mut AsyncApp,
) -> Result<SshConnection, Ended> {
    let closing = |_| refused(Outcome::Stopped, LOCKED);
    let authorized = this.update(cx, |this, cx| {
        this.authorize(call, host, action, client, cx)
    });
    let (target, question) = authorized.map_err(closing)??;
    if let Some(answered) = question {
        wait_for_user(answered, cx).await?;
    }
    let connecting = this.update(cx, |this, cx| {
        this.session.set_outcome(call, Outcome::Running);
        cx.notify();
        this.connect(&target, cx)
    });
    let connected = connecting.map_err(closing)??.await;
    let connection = connected.map_err(|text| refused(Outcome::Failed, text))?;
    this.update(cx, |this, cx| this.check_still_open(&target, cx))
        .map_err(closing)??;
    Ok(connection)
}

async fn wait_for_user(answered: oneshot::Receiver<bool>, cx: &AsyncApp) -> Result<(), Ended> {
    match within(ANSWER_LIMIT, answered, cx).await {
        Some(Ok(true)) => Ok(()),
        Some(_) => Err(refused(Outcome::Denied, DENIED)),
        None => Err(refused(Outcome::Denied, NOBODY_ANSWERED)),
    }
}

/// `None` when `limit` passes first.
async fn within<T>(limit: Duration, work: impl Future<Output = T>, cx: &AsyncApp) -> Option<T> {
    let timer = cx.background_executor().timer(limit);
    pin_mut!(work, timer);
    match select(work, timer).await {
        Either::Left((done, _)) => Some(done),
        Either::Right(_) => None,
    }
}

async fn connect(
    route: crate::ssh::SshRoute,
    cx: &AsyncApp,
) -> Result<SshConnection, &'static str> {
    let connection = SshConnection::spawn(route);
    let events = connection.subscribe_events();
    let signed_in = async {
        while let Ok(event) = events.recv().await {
            match event {
                SshConnectionEvent::Connected => return Ok(()),
                // Dropping a prompt is a "no". Only the user may answer one, in a tab.
                SshConnectionEvent::HostKeyPrompt(_) | SshConnectionEvent::AuthPrompt(_) => {
                    return Err(OPEN_FIRST)
                }
                SshConnectionEvent::AuthFailed { .. } => return Err(NOT_CONNECTED),
                _ => {}
            }
        }
        Err(NOT_CONNECTED)
    };
    let signed_in = within(CONNECT_LIMIT, signed_in, cx).await;
    signed_in.unwrap_or(Err(NOT_CONNECTED))?;
    Ok(connection)
}

async fn perform(connection: &SshConnection, action: &Action, cx: &AsyncApp) -> Ended {
    match action {
        Action::Run { command, timeout } => {
            match connection.run_script(command, None, *timeout).await {
                Ok(output) => {
                    let text = calls::output_text(&output);
                    (Outcome::Done(output.exit_code), Answer::ok(text))
                }
                Err(error) => refused(Outcome::Failed, command_problem(error, *timeout)),
            }
        }
        Action::Read { path } => {
            let read = async {
                let (sftp, _home) = connection.open_sftp().await.map_err(|e| e.to_string())?;
                // One byte more tells a file that fits from one that does not.
                let head = sftp.read_head(path.clone(), calls::MAX_READ + 1).await;
                calls::file_text(head.map_err(|e| format!("{e:#}"))?)
            };
            file_ended(within(FILE_LIMIT, read, cx).await, READ_TOO_LATE)
        }
        Action::Write { path, content } => {
            let write = async {
                let (sftp, _home) = connection.open_sftp().await.map_err(|e| e.to_string())?;
                let written = sftp.write_file(path.clone(), content.clone().into_bytes());
                written.await.map_err(|e| format!("{e:#}"))?;
                Ok(format!("Wrote {} bytes.", content.len()))
            };
            file_ended(within(FILE_LIMIT, write, cx).await, WRITE_TOO_LATE)
        }
    }
}

fn file_ended(result: Option<Result<String, String>>, too_late: &str) -> Ended {
    match result {
        Some(Ok(text)) => (Outcome::Done(None), Answer::ok(text)),
        Some(Err(error)) => refused(Outcome::Failed, error),
        None => refused(Outcome::Failed, too_late),
    }
}

fn command_problem(error: CommandError, timeout: Duration) -> String {
    match error {
        CommandError::Closed => CONNECTION_LOST.to_string(),
        CommandError::Refused(reason) => format!("The host refused to run the command: {reason}"),
        CommandError::TimedOut => format!(
            "The command did not finish within {} seconds, and flint stopped waiting. It may \
             still run on the host.",
            timeout.as_secs()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(call: u64) -> LogEntry {
        LogEntry {
            call,
            at: 0,
            host: "web".into(),
            tool: "run_command",
            subject: "uptime".into(),
            outcome: Outcome::Running,
        }
    }

    #[test]
    fn the_log_keeps_the_newest_calls_and_their_outcome() {
        let mut session = AgentSession::default();
        for call in 0..MAX_LOG as u64 + 5 {
            session.note(entry(call));
        }
        assert_eq!(session.log.len(), MAX_LOG);
        assert_eq!(session.log[0].call, 5);
        session.set_outcome(7, Outcome::Done(Some(1)));
        // Pushed out of the log already.
        session.set_outcome(1, Outcome::Failed);
        assert_eq!(session.log[2].outcome, Outcome::Done(Some(1)));
        let changed = session.log.iter().filter(|e| e.outcome != Outcome::Running);
        assert_eq!(changed.count(), 1);
    }

    #[test]
    fn a_write_that_ran_out_of_time_may_still_land() {
        let text = |ended: Ended| format!("{:?}", ended.1);
        assert!(text(file_ended(None, WRITE_TOO_LATE)).contains("may still be written"));
        assert!(!text(file_ended(None, READ_TOO_LATE)).contains("written"));
    }

    /// A call runs as long as its task is kept, and ends when it is dropped.
    #[test]
    fn only_the_calls_of_the_host_are_cut_off() {
        let (web, db) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let mut session = AgentSession::default();
        let mut answers = Vec::new();
        for (call, host) in [(1, web), (2, db), (3, web)] {
            session.note(entry(call));
            let task = Task::ready(());
            session.running.insert(call, Running { host, task });
            let target = Target::for_test("example.com");
            session.grants.grant(target.clone());
            let action = Action::Read { path: "/a".into() };
            let (label, client) = ("web".into(), String::new());
            let question = Question {
                call,
                target,
                label,
                jump: None,
                client,
                action,
            };
            answers.push(session.questions.add(question).unwrap());
        }
        assert!(session.grants.has(web));
        session.cut_off(web);
        assert!(!session.grants.has(web));
        assert_eq!(session.running.keys().collect::<Vec<_>>(), [&2]);
        let outcomes: Vec<_> = session.log.iter().map(|entry| entry.outcome).collect();
        let expected = [Outcome::Stopped, Outcome::Running, Outcome::Stopped];
        assert_eq!(outcomes, expected);
        assert!(answers[0].try_recv().is_err() && answers[2].try_recv().is_err());
        assert_eq!(answers[1].try_recv(), Ok(None));
        // What a lock does.
        session = AgentSession::default();
        assert!(answers[1].try_recv().is_err());
        assert!(session.questions.first().is_none() && session.log.is_empty());
    }
}
