//! systemd services, listed and controlled through `systemctl`.

use std::collections::HashMap;

use flint_core::remote_command::CommandOutput;

use super::{carries_the_connection, clean_text, host_message, next_word, ToolError};
use crate::i18n::{tr, tr_in};
use crate::shell::shell_quote;

const FILES_MARKER: &str = "@unit-files";

/// The first command names what is loaded, the second adds what is not.
pub const LIST_SCRIPT: &str =
    "systemctl list-units --type=service --all --plain --no-legend --no-pager || exit
echo @unit-files
systemctl list-unit-files --type=service --no-legend --no-pager";

pub const SYSTEM_LOG_COMMAND: &str = "journalctl -n 200 -f";
pub const ERRORS_COMMAND: &str = "journalctl -b -p err -n 200 -f";

/// Checked on the way in: no option, no space and nothing a shell would run.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UnitName(String);

const SUFFIX: &str = ".service";

impl UnitName {
    fn parse(text: &str) -> Option<Self> {
        let is_plain = |b: u8| b.is_ascii_alphanumeric() || b":_.\\@-".contains(&b);
        let label = text.strip_suffix(SUFFIX)?;
        let is_name = !label.is_empty() && !text.starts_with('-') && text.bytes().all(is_plain);
        is_name.then(|| Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn label(&self) -> &str {
        self.0.strip_suffix(SUFFIX).unwrap_or(&self.0)
    }

    /// `foo@.service` only makes `foo@name.service`; it never runs itself.
    fn is_template(&self) -> bool {
        self.label().ends_with('@')
    }

    /// Without it the user may not get back in.
    pub fn carries_the_connection(&self) -> bool {
        let program = self.label().split('@').next().unwrap_or_default();
        program == "user" || carries_the_connection(program)
    }

    /// systemd lists these like any other stopped unit.
    pub fn takes_the_host_down(&self) -> bool {
        [
            "emergency",
            "rescue",
            "systemd-exit",
            "systemd-halt",
            "systemd-hibernate",
            "systemd-hybrid-sleep",
            "systemd-kexec",
            "systemd-poweroff",
            "systemd-reboot",
            "systemd-soft-reboot",
            "systemd-suspend",
            "systemd-suspend-then-hibernate",
            "systemd-sysupdate-reboot",
        ]
        .contains(&self.label())
    }

    pub fn logs_command(&self) -> String {
        format!("journalctl -u {} -n 200 -f", shell_quote(&self.0))
    }
}

/// In the order of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServiceGroup {
    Failed,
    Running,
    Stopped,
}

impl ServiceGroup {
    pub fn label(self) -> &'static str {
        match self {
            Self::Failed => tr_in("services", "Failed"),
            Self::Running => tr_in("services", "Running"),
            Self::Stopped => tr_in("services", "Stopped"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: UnitName,
    pub description: String,
    pub group: ServiceGroup,
    /// systemd's own word, like "running", "exited" or "auto-restart".
    pub state: String,
    /// On its way up or down, or waiting to be started again.
    pub is_changing: bool,
    pub is_masked: bool,
    /// `None` for a unit that cannot be switched on or off by itself.
    pub starts_at_boot: Option<bool>,
}

impl Service {
    pub fn details(&self) -> String {
        if self.description.is_empty() {
            return match self.is_masked {
                true => tr("Cannot start until it is unmasked (systemctl unmask)").to_string(),
                false => self.state.clone(),
            };
        }
        if self.group == ServiceGroup::Running && self.state != "running" {
            return format!("{} \u{b7} {}", self.state, self.description);
        }
        self.description.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Restart,
    Stop,
    Enable,
    Disable,
}

impl ServiceAction {
    pub const ALL: [ServiceAction; 5] = [
        Self::Start,
        Self::Restart,
        Self::Stop,
        Self::Enable,
        Self::Disable,
    ];

    fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Restart => "restart",
            Self::Stop => "stop",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }

    pub fn progress(self) -> &'static str {
        match self {
            Self::Start => tr("Starting\u{2026}"),
            Self::Restart => tr("Restarting\u{2026}"),
            Self::Stop => tr("Stopping\u{2026}"),
            Self::Enable | Self::Disable => tr_in("service", "Changing\u{2026}"),
        }
    }

    pub fn is_offered(self, service: &Service) -> bool {
        let is_running = service.group == ServiceGroup::Running;
        !service.is_masked
            && match self {
                Self::Start => !is_running,
                Self::Restart | Self::Stop => is_running,
                Self::Enable => service.starts_at_boot == Some(false),
                Self::Disable => service.starts_at_boot == Some(true),
            }
    }

    pub fn command(self, name: &UnitName) -> String {
        format!(
            "systemctl --no-ask-password {} -- {}",
            self.verb(),
            shell_quote(&name.0)
        )
    }
}

/// Only what is said before anything was done. A unit that failed to start
/// must not be started a second time.
pub fn is_refused(output: &CommandOutput) -> bool {
    let said = output.stderr.to_lowercase();
    !output.is_success()
        && [
            "access denied",
            "authentication required",
            "must be root",
            // An older systemd on a host without polkit.
            "policykit1 was not provided",
        ]
        .iter()
        .any(|part| said.contains(part))
}

pub fn read_services(output: &CommandOutput) -> Result<Vec<Service>, ToolError> {
    // A cut list has no exit code.
    if output.is_success() || output.is_truncated {
        return Ok(parse_services(&output.stdout));
    }
    Err(ToolError::new(
        tr("systemd reported an error."),
        Some(host_message(output)),
    ))
}

fn parse_services(output: &str) -> Vec<Service> {
    let mut lines = output.lines();
    let mut services: HashMap<UnitName, Service> = lines
        .by_ref()
        .take_while(|line| line.trim() != FILES_MARKER)
        .filter_map(parse_unit)
        .map(|service| (service.name.clone(), service))
        .collect();
    for (name, state) in lines.filter_map(parse_unit_file) {
        let service = services
            .entry(name.clone())
            .or_insert_with(|| not_loaded(name));
        service.is_masked |= state.starts_with("masked");
        service.starts_at_boot = match state {
            "enabled" => Some(true),
            "disabled" => Some(false),
            _ => None,
        };
    }
    let mut services: Vec<Service> = services.into_values().collect();
    services.sort_by_cached_key(|service| {
        let name = service.name.0.clone();
        (service.group, name.to_lowercase(), name)
    });
    services
}

/// "UNIT LOAD ACTIVE SUB DESCRIPTION". Some versions mark a bad unit in front
/// of the name even with `--plain`.
fn parse_unit(line: &str) -> Option<Service> {
    let (first, rest) = next_word(line)?;
    let is_mark = !first.is_ascii() || first == "*" || first == "x";
    let (name, rest) = if is_mark {
        next_word(rest)?
    } else {
        (first, rest)
    };
    let (load, rest) = next_word(rest)?;
    let (active, rest) = next_word(rest)?;
    let (sub, rest) = next_word(rest)?;
    if load == "not-found" {
        return None;
    }
    let name = UnitName::parse(name)?;
    let description = clean_text(rest.trim());
    let group = match active {
        "failed" => ServiceGroup::Failed,
        "inactive" => ServiceGroup::Stopped,
        _ => ServiceGroup::Running,
    };
    Some(Service {
        // Without a description systemd repeats the name.
        description: if description == name.0 {
            String::new()
        } else {
            description
        },
        group,
        state: clean_text(if group == ServiceGroup::Stopped {
            active
        } else {
            sub
        }),
        is_changing: !["active", "inactive", "failed"].contains(&active),
        is_masked: load == "masked",
        starts_at_boot: None,
        name,
    })
}

/// "UNIT STATE", and in newer versions "PRESET". An alias is another name of
/// a unit that has a row of its own.
fn parse_unit_file(line: &str) -> Option<(UnitName, &str)> {
    let (name, rest) = next_word(line)?;
    let (state, _) = next_word(rest)?;
    let name = UnitName::parse(name)?;
    (!name.is_template() && state != "alias").then_some((name, state))
}

fn not_loaded(name: UnitName) -> Service {
    Service {
        name,
        description: String::new(),
        group: ServiceGroup::Stopped,
        state: "inactive".to_string(),
        is_changing: false,
        is_masked: false,
        starts_at_boot: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From systemd 255 on Ubuntu 24.04.
    const LISTED: &str = "\
apt-daily.service                            loaded    inactive dead    Daily apt download activities
auditd.service                               masked    inactive dead    auditd.service
connman.service                              not-found inactive dead    connman.service
console-setup.service                        loaded    active   exited  Set console font and keymap
nginx.service                                loaded    active   running A high performance web server and a reverse proxy server
ssh.service                                  loaded    active   running OpenBSD Secure Shell server
systemd-logind.service                       loaded    active   running User Login Management
user@501.service                             loaded    active   running User Manager for UID 501
@unit-files
apt-daily.service                            static          -
auditd.service                               masked-runtime  enabled
autovt@.service                              alias           -
console-getty.service                        enabled-runtime disabled
console-setup.service                        enabled         enabled
cryptdisks.service                           masked          enabled
dbus-org.freedesktop.login1.service          alias           -
getty@.service                               enabled         enabled
nginx.service                                disabled        enabled
ssh.service                                  enabled         enabled
sshd.service                                 alias           -
systemd-sysupdate.service                    indirect        enabled
user@.service                                static          -
";

    fn named<'a>(services: &'a [Service], label: &str) -> &'a Service {
        let found = services
            .iter()
            .find(|service| service.name.label() == label);
        found.unwrap_or_else(|| panic!("{label} is missing"))
    }

    fn offered(service: &Service) -> Vec<ServiceAction> {
        ServiceAction::ALL
            .into_iter()
            .filter(|action| action.is_offered(service))
            .collect()
    }

    #[test]
    fn units_and_their_files_become_one_list() {
        let services = parse_services(LISTED);
        let rows: Vec<_> = services
            .iter()
            .map(|service| (service.group, service.name.label()))
            .collect();
        use ServiceGroup::{Running, Stopped};
        assert_eq!(
            rows,
            [
                (Running, "console-setup"),
                (Running, "nginx"),
                (Running, "ssh"),
                (Running, "systemd-logind"),
                (Running, "user@501"),
                (Stopped, "apt-daily"),
                (Stopped, "auditd"),
                (Stopped, "console-getty"),
                (Stopped, "cryptdisks"),
                (Stopped, "systemd-sysupdate"),
            ]
        );
        assert_eq!(
            named(&services, "console-setup").details(),
            "exited \u{b7} Set console font and keymap"
        );
        assert_eq!(
            named(&services, "ssh").details(),
            "OpenBSD Secure Shell server"
        );
        assert_eq!(
            named(&services, "auditd").details(),
            "Cannot start until it is unmasked (systemctl unmask)"
        );
        assert_eq!(named(&services, "console-getty").details(), "inactive");
    }

    #[test]
    fn only_what_a_unit_can_do_is_offered() {
        use ServiceAction::{Disable, Enable, Restart, Start, Stop};
        let services = parse_services(LISTED);
        let actions = |label| offered(named(&services, label));
        assert_eq!(actions("ssh"), [Restart, Stop, Disable]);
        assert_eq!(actions("nginx"), [Restart, Stop, Enable]);
        assert_eq!(actions("user@501"), [Restart, Stop]);
        assert_eq!(actions("apt-daily"), [Start]);
        assert_eq!(actions("console-getty"), [Start]);
        assert_eq!(actions("systemd-sysupdate"), [Start]);
        assert_eq!(actions("auditd"), []);
        assert_eq!(actions("cryptdisks"), []);
    }

    #[test]
    fn marks_and_other_columns_are_read() {
        let output = "\u{25cf} web.service loaded failed failed The web\n\
            * old.service not-found inactive dead old.service\n\
            x x.service loaded failed failed X\n  \
            loop.service   loaded activating auto-restart   Loops  twice\n\
            @unit-files\nweb.service enabled\nidle.service disabled\n";
        let services = parse_services(output);
        let names: Vec<_> = services.iter().map(|s| s.name.label()).collect();
        assert_eq!(names, ["web", "x", "loop", "idle"]);
        assert_eq!(services[0].group, ServiceGroup::Failed);
        assert_eq!(services[0].starts_at_boot, Some(true));
        assert_eq!(offered(&services[0])[0], ServiceAction::Start);
        assert!(services[2].is_changing && !services[1].is_changing);
        assert_eq!(services[2].details(), "auto-restart \u{b7} Loops  twice");
        assert_eq!(services[3].starts_at_boot, Some(false));
    }

    #[test]
    fn a_failed_list_is_an_error() {
        let failed = CommandOutput {
            stderr: "Failed to connect to bus: No such file or directory\n".to_string(),
            exit_code: Some(1),
            ..CommandOutput::default()
        };
        let error = read_services(&failed).unwrap_err();
        assert!(error.detail.unwrap().contains("connect to bus"));
        let cut = CommandOutput {
            stdout: LISTED[..500].to_string(),
            is_truncated: true,
            ..CommandOutput::default()
        };
        assert!(!read_services(&cut).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_first_command_decides_whether_the_list_failed() {
        let run = |systemctl: &str| {
            std::process::Command::new("sh")
                .args([
                    "-c",
                    &format!("systemctl() {{ {systemctl}; }}\n{LIST_SCRIPT}"),
                ])
                .output()
                .unwrap()
        };
        let failed = run("[ \"$1\" = list-unit-files ]");
        assert!(!failed.status.success() && failed.stdout.is_empty());
        let listed = run("echo \"$1.service loaded active running X\"");
        assert!(listed.status.success());
        assert_eq!(
            parse_services(&String::from_utf8_lossy(&listed.stdout)).len(),
            2
        );
    }

    #[test]
    fn a_hostile_name_is_refused() {
        for name in [
            "-x.service",
            "a b.service",
            "$(x).service",
            "x.service;ls",
            "x.service\n",
            "'x'.service",
            "\u{430}.service",
            ".service",
            "x.socket",
            "",
        ] {
            assert_eq!(UnitName::parse(name), None, "{name}");
            let line = format!("{name} loaded active running X");
            assert_eq!(parse_unit(&line).filter(|s| s.name.0 != "x.service"), None);
        }
        let name = UnitName::parse(r"dev-disk-by\x2duuid.service").unwrap();
        assert_eq!(
            ServiceAction::Stop.command(&name),
            r"systemctl --no-ask-password stop -- 'dev-disk-by'\\'x2duuid.service'"
        );
        assert_eq!(
            UnitName::parse("nginx.service").unwrap().logs_command(),
            "journalctl -u 'nginx.service' -n 200 -f"
        );
    }

    #[test]
    fn units_that_carry_the_connection_are_known() {
        for (name, is_risky) in [
            ("ssh.service", true),
            ("sshd.service", true),
            ("wg-quick@wg0.service", true),
            ("NetworkManager.service", true),
            ("openvpn-client@office.service", true),
            ("netplan-wpa-wlan0.service", true),
            ("user@501.service", true),
            ("nginx.service", false),
            ("ssh-agent.service", false),
        ] {
            let name = UnitName::parse(name).unwrap();
            assert_eq!(name.carries_the_connection(), is_risky, "{name:?}");
            assert!(!name.takes_the_host_down());
        }
        let poweroff = UnitName::parse("systemd-poweroff.service").unwrap();
        assert!(poweroff.takes_the_host_down());
    }

    #[test]
    fn a_unit_that_failed_to_start_is_not_a_refusal() {
        let refused = |stderr: &str| {
            is_refused(&CommandOutput {
                stderr: stderr.to_string(),
                exit_code: Some(1),
                ..CommandOutput::default()
            })
        };
        assert!(refused(
            "Failed to restart nginx.service: Interactive authentication required.\n\
             See system logs and 'systemctl status nginx.service' for details."
        ));
        assert!(refused("Failed to stop nginx.service: Access denied"));
        assert!(refused(
            "Failed to restart nginx.service: The name org.freedesktop.PolicyKit1 was not \
             provided by any .service files"
        ));
        assert!(!refused(
            "Job for nginx.service failed because the control process exited with error code.\n\
             See \"systemctl status nginx.service\" and \"journalctl -xeu nginx.service\"."
        ));
        assert!(!refused(
            "Failed to start x.service: Unit x.service not found."
        ));
        assert!(!is_refused(&CommandOutput {
            stderr: "Access denied".to_string(),
            exit_code: Some(0),
            ..CommandOutput::default()
        }));
    }
}
