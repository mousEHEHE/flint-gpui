//! Docker and Podman containers, listed and controlled through their own
//! command line, so the user's contexts and rootless setups work.

use crate::i18n::{tr, tr_in};
use crate::trf;
use flint_core::remote_command::CommandOutput;
use serde_json::Value;

use super::{clean_text, host_message, is_sudo_missing, is_sudo_refused, ToolError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Docker,
    Podman,
}

impl Engine {
    fn program(self) -> &'static str {
        match self {
            Engine::Docker => "docker",
            Engine::Podman => "podman",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Engine::Docker => "Docker",
            Engine::Podman => "Podman",
        }
    }
}

/// Hex digits only, checked on the way in, so it is safe in any command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerId(String);

const SHORT_ID_LEN: usize = 12;

impl ContainerId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn parse(text: &str) -> Option<Self> {
        let is_id = text.len() >= SHORT_ID_LEN && text.bytes().all(|b| b.is_ascii_hexdigit());
        is_id.then(|| Self(text[..SHORT_ID_LEN].to_string()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerState {
    Running,
    Paused,
    Restarting,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub id: ContainerId,
    pub name: String,
    pub image: String,
    /// The engine's own words, like "Up 2 hours (healthy)".
    pub status: String,
    pub state: ContainerState,
    exit_code: Option<i64>,
    /// The compose project it belongs to.
    pub project: Option<String>,
}

/// 128 + SIGKILL: "docker stop" after its wait, but also the system out of memory.
const KILLED: i64 = 137;
/// 128 + SIGTERM, the normal end of a stopped program.
const TERMINATED: i64 = 143;

impl Container {
    pub fn has_failed(&self) -> bool {
        self.state == ContainerState::Stopped
            && self
                .exit_code
                .is_some_and(|code| ![0, KILLED, TERMINATED].contains(&code))
    }

    /// The status, with a word for an end that was not a normal one.
    pub fn status_text(&self) -> String {
        let Some(code) = self.exit_code else {
            return self.status.clone();
        };
        let end = if self.has_failed() {
            trf!("Failed with code {code}", code = code)
        } else if self.state == ContainerState::Stopped && code == KILLED {
            trf!("Killed, code {code}", code = code)
        } else {
            return self.status.clone();
        };
        // "Exited (1) 2 hours ago": what is left is the time.
        match self.status.split_once(')') {
            Some((_, time)) if !time.trim().is_empty() => format!("{end} \u{b7} {}", time.trim()),
            _ => end,
        }
    }

    pub fn is_unhealthy(&self) -> bool {
        self.status.contains("(unhealthy)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Restart,
    Stop,
    Remove,
}

impl ContainerAction {
    pub const ALL: [ContainerAction; 4] = [Self::Start, Self::Restart, Self::Stop, Self::Remove];

    fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Restart => "restart",
            Self::Stop => "stop",
            Self::Remove => "rm",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Start => tr("Start"),
            Self::Restart => tr("Restart"),
            Self::Stop => tr("Stop"),
            Self::Remove => tr_in("container", "Remove"),
        }
    }

    pub fn question(self, name: &str) -> String {
        match self {
            Self::Start => trf!("Start {name}?", name = name),
            Self::Restart => trf!("Restart {name}?", name = name),
            Self::Stop => trf!("Stop {name}?", name = name),
            Self::Remove => trf!("Remove container {name}?", name = name),
        }
    }

    pub fn progress(self) -> &'static str {
        match self {
            Self::Start => tr("Starting\u{2026}"),
            Self::Restart => tr("Restarting\u{2026}"),
            Self::Stop => tr("Stopping\u{2026}"),
            Self::Remove => tr("Removing\u{2026}"),
        }
    }

    pub fn is_offered(self, state: ContainerState) -> bool {
        let is_stopped = state == ContainerState::Stopped;
        match self {
            Self::Start | Self::Remove => is_stopped,
            Self::Restart | Self::Stop => !is_stopped,
        }
    }

    pub fn command(self, engine: Engine, id: &ContainerId) -> String {
        format!("{} {} {}", engine.program(), self.verb(), id.0)
    }
}

/// `{{json .}}` alone makes Docker add up the size of every container, which
/// is slow and loads the disk.
pub fn list_command(engine: Engine) -> String {
    format!(
        "{} ps -a --size=false --no-trunc --format '{{{{json .}}}}'",
        engine.program()
    )
}

/// Typed into a terminal, where sudo can ask for the password.
pub fn logs_command(engine: Engine, id: &ContainerId, is_sudo: bool) -> String {
    let sudo = if is_sudo { "sudo " } else { "" };
    format!("{sudo}{} logs -f --tail 200 {}", engine.program(), id.0)
}

pub fn shell_command(engine: Engine, id: &ContainerId, is_sudo: bool) -> String {
    let sudo = if is_sudo { "sudo " } else { "" };
    let script = "command -v bash >/dev/null 2>&1 && exec bash; exec sh";
    format!(
        "{sudo}{} exec -it {} sh -c {}",
        engine.program(),
        id.0,
        crate::shell::shell_quote(script)
    )
}

/// Only the engine's own words about its socket count: "permission denied"
/// from inside a container would be the same as root.
pub fn is_permission_error(output: &CommandOutput) -> bool {
    let said = output.stderr.to_lowercase();
    !output.is_success()
        && said.contains("permission denied")
        && (said.contains("trying to connect") || said.contains("dial unix"))
}

pub fn failure(engine: Engine, is_sudo: bool, output: &CommandOutput) -> ToolError {
    let name = engine.label();
    let detail = Some(host_message(output));
    let is_sudo_useless = is_sudo && (is_sudo_refused(output) || is_sudo_missing(output));
    if is_permission_error(output) || is_sudo_useless {
        return ToolError {
            title: trf!(
                "This user may not use {name}. Add it to the {group} group and sign in again, \
                 or allow sudo without a password.",
                name = name,
                group = engine.program()
            ),
            detail,
            is_permission: true,
        };
    }
    let said = output.stderr.to_lowercase();
    if said.contains("cannot connect to") || said.contains("failed to connect to the docker") {
        return ToolError::new(
            trf!("{name} is not running on this host.", name = name),
            detail,
        );
    }
    ToolError::new(trf!("{name} reported an error.", name = name), detail)
}

/// One JSON object per line. A line that is not one, like the last of a cut
/// output, is left out.
pub fn parse_containers(output: &str) -> Vec<Container> {
    output.lines().filter_map(parse_container).collect()
}

/// Podman names its fields and types them a little differently.
fn parse_container(line: &str) -> Option<Container> {
    let row: Value = serde_json::from_str(line.trim()).ok()?;
    let text = |keys: &[&str]| -> String {
        let value = keys.iter().find_map(|key| row.get(key));
        clean_text(match value {
            Some(Value::String(text)) => text,
            Some(Value::Array(items)) => items.first().and_then(Value::as_str).unwrap_or(""),
            _ => "",
        })
    };
    let id = ContainerId::parse(&text(&["ID", "Id"]))?;
    let status = text(&["Status"]);
    let state_word = text(&["State"]).to_lowercase();
    // Docker before 20.10 has no State, and Podman may leave Status empty.
    let state = parse_state(if state_word.is_empty() {
        &status
    } else {
        &state_word
    });
    let name = match text(&["Names", "Name"]) {
        name if name.is_empty() => id.0.clone(),
        name => name,
    };
    let exit_code = status_exit_code(&status).or_else(|| row.get("ExitCode")?.as_i64());
    Some(Container {
        exit_code,
        name,
        image: short_image(&text(&["Image"])),
        status: if status.is_empty() {
            state_word
        } else {
            status
        },
        state,
        project: row.get("Labels").and_then(compose_project),
        id,
    })
}

/// Docker says it only here: "Exited (137) 2 weeks ago".
fn status_exit_code(status: &str) -> Option<i64> {
    let (code, _) = status.strip_prefix("Exited (")?.split_once(')')?;
    code.parse().ok()
}

fn parse_state(text: &str) -> ContainerState {
    let text = text.to_lowercase();
    if text.contains("paused") {
        ContainerState::Paused
    } else if text.starts_with("restarting") {
        ContainerState::Restarting
    } else if text.starts_with("running") || text.starts_with("up") {
        ContainerState::Running
    } else {
        ContainerState::Stopped
    }
}

/// An image without a tag shows as its whole digest.
fn short_image(image: &str) -> String {
    let digest = image.strip_prefix("sha256:").unwrap_or(image);
    if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return digest[..SHORT_ID_LEN].to_string();
    }
    image.to_string()
}

const PROJECT_LABEL: &str = "com.docker.compose.project";

/// Docker gives the labels as "a=b,c=d", where a value may hold commas too.
fn compose_project(labels: &Value) -> Option<String> {
    let project = match labels {
        Value::Object(labels) => labels.get(PROJECT_LABEL)?.as_str()?,
        Value::String(labels) => labels
            .split(',')
            .find_map(|label| label.strip_prefix(PROJECT_LABEL)?.strip_prefix('='))?,
        _ => return None,
    };
    let project = clean_text(project);
    (!project.is_empty()).then_some(project)
}

/// By compose project, then the ones without. Running ones come first, both
/// among the groups and inside each.
pub fn grouped(mut containers: Vec<Container>) -> Vec<(Option<String>, Vec<Container>)> {
    let is_stopped = |container: &Container| container.state == ContainerState::Stopped;
    containers.sort_by_key(|container| (is_stopped(container), container.name.to_lowercase()));
    let mut groups: Vec<(Option<String>, Vec<Container>)> = Vec::new();
    for container in containers {
        match groups
            .iter_mut()
            .find(|(name, _)| *name == container.project)
        {
            Some((_, group)) => group.push(container),
            None => groups.push((container.project.clone(), vec![container])),
        }
    }
    groups.sort_by_key(|(project, group)| {
        let name = project.as_ref().map(|name| name.to_lowercase());
        (group.iter().all(is_stopped), project.is_none(), name)
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "a6806db8d27879891e3f81bc8b494b7d9df5a61de8524d2197477a714bb12734";

    fn failed(stderr: &str) -> CommandOutput {
        CommandOutput {
            stderr: stderr.to_string(),
            exit_code: Some(1),
            ..CommandOutput::default()
        }
    }

    fn docker_line(name: &str, state: &str, status: &str, labels: &str) -> String {
        serde_json::json!({
            "Command": "\"docker-entrypoint.s\u{2026}\"",
            "ID": ID,
            "Image": "postgres:17",
            "Labels": labels,
            "Names": name,
            "Ports": "127.0.0.1:54329->5432/tcp",
            "Size": "0B",
            "State": state,
            "Status": status,
        })
        .to_string()
    }

    #[test]
    fn a_docker_line_is_read() {
        let labels = "com.docker.compose.project.config_files=/a/compose.yaml,/b/dev.yaml,\
            com.docker.compose.project.working_dir=/a,com.docker.compose.project=shop,\
            com.docker.compose.service=db";
        let line = docker_line("shop-db-1", "running", "Up 16 hours (unhealthy)", labels);
        let containers = parse_containers(&line);
        assert_eq!(containers.len(), 1);
        let container = &containers[0];
        assert_eq!(container.id.0, "a6806db8d278");
        assert_eq!(container.name, "shop-db-1");
        assert_eq!(container.image, "postgres:17");
        assert_eq!(container.status, "Up 16 hours (unhealthy)");
        assert_eq!(container.state, ContainerState::Running);
        assert_eq!(container.project.as_deref(), Some("shop"));
        assert!(container.is_unhealthy());
    }

    #[test]
    fn a_podman_line_is_read() {
        let line = format!(
            r#"{{"AutoRemove":false,"Command":["nginx"],"Exited":true,"ExitCode":1,"Id":"{ID}",
            "Image":"docker.io/library/nginx:latest","Labels":{{"com.docker.compose.project":"web"}},
            "Names":["web_nginx_1"],"Ports":[{{"host_port":8080}}],"State":"exited","Status":""}}"#
        )
        .replace('\n', "");
        let containers = parse_containers(&line);
        assert_eq!(containers[0].name, "web_nginx_1");
        assert_eq!(containers[0].status, "exited");
        assert_eq!(containers[0].state, ContainerState::Stopped);
        assert_eq!(containers[0].project.as_deref(), Some("web"));

        // Containers without labels have `null` there, and pods several names.
        let line = format!(r#"{{"Id":"{ID}","Names":["a","b"],"Labels":null,"State":"paused"}}"#);
        let containers = parse_containers(&line);
        assert_eq!(containers[0].name, "a");
        assert_eq!(containers[0].state, ContainerState::Paused);
        assert_eq!(containers[0].project, None);
    }

    #[test]
    fn an_old_docker_has_the_state_in_the_status_only() {
        for (status, state) in [
            ("Up 3 days", ContainerState::Running),
            ("Up 3 days (Paused)", ContainerState::Paused),
            ("Restarting (1) 4 seconds ago", ContainerState::Restarting),
            ("Exited (137) 2 weeks ago", ContainerState::Stopped),
            ("Created", ContainerState::Stopped),
            ("Dead", ContainerState::Stopped),
        ] {
            let line = format!(r#"{{"ID":"{ID}","Names":"x","Status":"{status}"}}"#);
            assert_eq!(parse_containers(&line)[0].state, state, "{status}");
        }
    }

    #[test]
    fn a_failed_container_is_told_from_a_stopped_one() {
        for (status, has_failed, shown) in [
            ("Exited (0) 2 days ago", false, "Exited (0) 2 days ago"),
            ("Exited (143) 1 hour ago", false, "Exited (143) 1 hour ago"),
            (
                "Exited (137) 1 hour ago",
                false,
                "Killed, code 137 \u{b7} 1 hour ago",
            ),
            (
                "Exited (1) 5 minutes ago",
                true,
                "Failed with code 1 \u{b7} 5 minutes ago",
            ),
            ("Created", false, "Created"),
        ] {
            let container = &parse_containers(&docker_line("db", "exited", status, ""))[0];
            assert_eq!(container.has_failed(), has_failed, "{status}");
            assert_eq!(container.status_text(), shown);
        }
        let podman = format!(r#"{{"Id":"{ID}","State":"exited","Status":"","ExitCode":2}}"#);
        assert_eq!(
            parse_containers(&podman)[0].status_text(),
            "Failed with code 2"
        );
    }

    #[test]
    fn a_hostile_container_cannot_reach_a_command() {
        for id in [
            "$(reboot)$(reboot)",
            "a6806db8d278; reboot",
            "-f",
            "",
            "a6806",
            "a6806db8d27\u{430}\u{430}",
        ] {
            let line = serde_json::json!({ "ID": id, "Names": "x", "State": "running" });
            assert!(parse_containers(&line.to_string()).is_empty(), "{id}");
        }
        let name = "\u{1b}]0;x\u{7}\u{1b}[31m'$(id)'\"\r\n";
        let container = &parse_containers(&docker_line(name, "exited", "Exited (0)", ""))[0];
        assert_eq!(container.name, "]0;x[31m'$(id)'\"");
        for action in ContainerAction::ALL {
            let command = action.command(Engine::Docker, &container.id);
            assert!(!command.contains("id)"), "{command}");
        }
    }

    #[test]
    fn a_cut_or_foreign_line_is_left_out() {
        let good = docker_line("a", "running", "Up", "");
        let output = format!("Emulate Docker CLI using podman.\n{good}\n{}", &good[..60]);
        assert_eq!(parse_containers(&output).len(), 1);
    }

    #[test]
    fn groups_and_rows_with_running_containers_come_first() {
        let lines = [
            docker_line("solo", "running", "Up", ""),
            docker_line(
                "old-1",
                "exited",
                "Exited (0)",
                "com.docker.compose.project=old",
            ),
            docker_line(
                "shop-api",
                "exited",
                "Exited (1)",
                "com.docker.compose.project=shop",
            ),
            docker_line(
                "shop-web",
                "running",
                "Up",
                "com.docker.compose.project=shop",
            ),
        ];
        let groups = grouped(parse_containers(&lines.join("\n")));
        let names: Vec<(Option<&str>, Vec<&str>)> = groups
            .iter()
            .map(|(project, group)| {
                let rows = group.iter().map(|container| container.name.as_str());
                (project.as_deref(), rows.collect())
            })
            .collect();
        assert_eq!(
            names,
            [
                (Some("shop"), vec!["shop-web", "shop-api"]),
                (None, vec!["solo"]),
                (Some("old"), vec!["old-1"]),
            ]
        );
    }

    #[test]
    fn commands_are_exact() {
        let id = ContainerId::parse(ID).unwrap();
        assert_eq!(
            list_command(Engine::Podman),
            "podman ps -a --size=false --no-trunc --format '{{json .}}'"
        );
        assert_eq!(
            ContainerAction::Remove.command(Engine::Docker, &id),
            "docker rm a6806db8d278"
        );
        assert_eq!(
            logs_command(Engine::Docker, &id, true),
            "sudo docker logs -f --tail 200 a6806db8d278"
        );
        assert_eq!(
            shell_command(Engine::Docker, &id, false),
            "docker exec -it a6806db8d278 sh -c \
             'command -v bash >/dev/null 2>&1 && exec bash; exec sh'"
        );
    }

    #[test]
    fn only_stopped_containers_can_be_removed() {
        for state in [
            ContainerState::Running,
            ContainerState::Paused,
            ContainerState::Restarting,
        ] {
            assert!(!ContainerAction::Remove.is_offered(state));
            assert!(ContainerAction::Stop.is_offered(state));
        }
        assert!(ContainerAction::Remove.is_offered(ContainerState::Stopped));
        assert!(!ContainerAction::Restart.is_offered(ContainerState::Stopped));
    }

    #[test]
    fn sudo_is_tried_for_the_socket_only() {
        for text in [
            "permission denied while trying to connect to the Docker daemon socket at \
             unix:///var/run/docker.sock: Get \"http://%2Fvar%2Frun%2Fdocker.sock/v1.47/containers\
             /json?all=1\": dial unix /var/run/docker.sock: connect: permission denied",
            "Got permission denied while trying to connect to the Docker daemon socket at unix:",
            "permission denied while trying to connect to the docker API at unix:///var/run/d.sock",
        ] {
            assert!(is_permission_error(&failed(text)), "{text}");
        }
        for text in [
            "Error response from daemon: OCI runtime start failed: exec: \"/run.sh\": permission \
             denied: unknown",
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker \
             daemon running?",
        ] {
            assert!(!is_permission_error(&failed(text)), "{text}");
        }
        let mut warned = failed("dial unix: permission denied");
        warned.exit_code = Some(0);
        assert!(!is_permission_error(&warned));
    }

    #[test]
    fn failures_say_what_to_do() {
        let refused = failure(
            Engine::Docker,
            true,
            &failed("sudo: a password is required\n"),
        );
        assert!(refused.is_permission);
        assert!(refused.title.contains("docker group"));
        assert_eq!(
            refused.detail.as_deref(),
            Some("sudo: a password is required")
        );

        let down = failure(
            Engine::Docker,
            false,
            &failed(
                "Cannot connect to the Docker daemon at unix:///x. Is the docker daemon running?",
            ),
        );
        assert_eq!(down.title, "Docker is not running on this host.");
        assert!(!down.is_permission);
        let newer = "failed to connect to the docker API at unix:///var/run/docker.sock; check if \
            the path is correct and if the daemon is running: dial unix /var/run/docker.sock: \
            connect: no such file or directory";
        assert_eq!(
            failure(Engine::Docker, false, &failed(newer)).title,
            down.title
        );

        let other = failure(
            Engine::Docker,
            true,
            &failed("Error response from daemon: No such container: a6806db8d278"),
        );
        assert!(!other.is_permission);
        assert!(other.detail.unwrap().contains("No such container"));
    }
}
