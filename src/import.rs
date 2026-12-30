//! Host import from external sources: `~/.ssh/config` (OpenSSH), PuTTY's
//! registry sessions (Windows), and `termius-export` JSON files. The files of
//! other programs are read in [`crate::import_files`]. Discovery only: turning [`ImportedHost`]s into vault entries is the import dialog's
//! job.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use uuid::Uuid;

use crate::connection::ForwardKind;
use crate::i18n::tr;
use crate::ssh_target::split_hop_address;
use crate::vault::backup::Backup;
use crate::vault::{AuthMethod, PortForward, ServerEntry, MAX_JUMP_HOSTS};
use crate::{key, trf};

/// How deep `Include` directives may nest before we stop following them.
/// Real configs use one level; the cap only guards against include cycles.
const MAX_INCLUDE_DEPTH: u32 = 8;

/// Key files `ssh` tries on its own when a host names no `IdentityFile`, in
/// the order we prefer them.
const DEFAULT_IDENTITY_NAMES: [&str; 3] = ["id_ed25519", "id_ecdsa", "id_rsa"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportSource {
    SshConfig,
    /// Only produced on Windows, where PuTTY keeps its sessions in the registry.
    #[cfg_attr(not(windows), allow(dead_code))]
    Putty,
    Termius,
    /// A file of flint's own "Export to a file".
    Backup,
    Csv,
    MobaXterm,
    Xshell,
    SecureCrt,
}

impl ImportSource {
    pub fn display_label(&self) -> &'static str {
        match self {
            ImportSource::SshConfig => key!("ssh config"),
            ImportSource::Putty => "PuTTY",
            ImportSource::Termius => "Termius",
            ImportSource::Backup => key!("flint backup"),
            ImportSource::Csv => "CSV",
            ImportSource::MobaXterm => "MobaXterm",
            ImportSource::Xshell => "Xshell",
            ImportSource::SecureCrt => "SecureCRT",
        }
    }

    /// Did the user pick it, or is it Termius read from this computer, which is shown the same?
    pub fn is_other_program_file(self) -> bool {
        use ImportSource::{Csv, MobaXterm, SecureCrt, Termius, Xshell};
        matches!(self, Termius | Csv | MobaXterm | Xshell | SecureCrt)
    }
}

/// One bastion named by a `ProxyJump`, resolved against the same config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpTarget {
    /// The label of the row that is this bastion.
    pub name: String,
    /// What the name resolves to: the alias's `HostName` when the config
    /// gives one, otherwise the name itself.
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
}

/// A host's `ProxyJump`, as far as the vault can represent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportedJump {
    /// Never empty. In the order they are connected to: the host itself is reached from the last.
    Route(Vec<JumpTarget>),
    /// Why there is no route. Dropping it would import the host as a direct
    /// connection with nothing said.
    Unusable(&'static str),
}

#[derive(Clone)]
pub struct ImportedHost {
    /// Host alias (ssh config), session name (PuTTY), or label (Termius).
    /// Becomes the label.
    pub label: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    /// Resolved `IdentityFile` path, if the config names one.
    pub identity_file: Option<PathBuf>,
    /// `identity_file` was not named by the config: it is a default key
    /// (`~/.ssh/id_ed25519` and friends) that `ssh` would try by itself.
    pub is_default_identity: bool,
    /// Private key material carried inline (Termius export).
    pub key_pem: Option<String>,
    /// User-given name of the inline key, if any.
    pub key_name: Option<String>,
    /// Passphrase of the inline key, when the export carries one.
    pub key_passphrase: Option<String>,
    /// Stored login password (Termius export).
    pub password: Option<String>,
    /// OS hint recorded by the source app (Termius export).
    pub os: Option<String>,
    /// Folder path, outermost first (Termius export).
    pub group_path: Vec<String>,
    /// Tag names (Termius export).
    pub tags: Vec<String>,
    /// Name of the snippet the source runs on connect (Termius export).
    pub startup_snippet: Option<String>,
    /// `ProxyJump` from the ssh config; `None` = connect directly.
    pub jump: Option<ImportedJump>,
    /// `ForwardAgent yes` in the ssh config.
    pub forward_agent: bool,
    /// `ProxyCommand` from the ssh config, tokens as written.
    pub proxy_command: Option<String>,
    /// `RemoteCommand` from the ssh config: typed into the shell on connect.
    pub remote_command: Option<String>,
    pub forwards: Vec<PortForward>,
    /// What the user wrote about the host (CSV).
    pub notes: Option<String>,
    /// What of this host is not imported, or not as it was. Short, for its row.
    pub warnings: Vec<String>,
    pub source: ImportSource,
}

impl ImportedHost {
    /// A host with only the universally available fields filled in; the
    /// Termius-specific extras default to empty.
    pub(crate) fn new(
        label: String,
        host: String,
        port: u16,
        username: Option<String>,
        source: ImportSource,
    ) -> Self {
        Self {
            label,
            host,
            // Port 0 cannot be dialed; the server form only takes 1..=65535.
            port: if port == 0 { 22 } else { port },
            username,
            identity_file: None,
            is_default_identity: false,
            key_pem: None,
            key_name: None,
            key_passphrase: None,
            password: None,
            os: None,
            group_path: Vec::new(),
            tags: Vec::new(),
            startup_snippet: None,
            jump: None,
            forward_agent: false,
            proxy_command: None,
            remote_command: None,
            forwards: Vec::new(),
            notes: None,
            warnings: Vec::new(),
            source,
        }
    }
}

/// How the import list shows a host of a backup. Its secrets stay in the backup, which is
/// also what gets imported.
pub fn backup_host(backup: &Backup, entry: &ServerEntry) -> ImportedHost {
    let shared = backup.snippets.iter().map(|s| (s.id, &s.name));
    let mut snippets = shared.chain(entry.snippets.iter().map(|s| (s.id, &s.name)));
    let username = (!entry.username.is_empty()).then(|| entry.username.clone());
    ImportedHost {
        password: matches!(entry.auth, AuthMethod::Password(_)).then(String::new),
        key_name: match entry.auth {
            AuthMethod::PrivateKey { key_id } => {
                let key = backup.keys.iter().find(|key| key.id == key_id);
                key.map(|key| key.name.clone())
            }
            _ => None,
        },
        group_path: backup.group_path(entry),
        tags: backup.tag_names(entry),
        startup_snippet: entry.startup_snippet.and_then(|id| {
            let (_, name) = snippets.find(|(snippet_id, _)| *snippet_id == id)?;
            Some(name.clone())
        }),
        jump: entry.jump_host.and_then(|id| {
            let jump = backup.entries.iter().find(|host| host.id == id)?;
            Some(ImportedJump::Route(vec![JumpTarget {
                name: jump.label.clone(),
                host: jump.host.clone(),
                port: jump.port,
                username: Some(jump.username.clone()),
            }]))
        }),
        proxy_command: entry.proxy_command.clone(),
        ..ImportedHost::new(
            entry.label.clone(),
            entry.host.clone(),
            entry.port,
            username,
            ImportSource::Backup,
        )
    }
}

/// Written by hand so that a log line or a panic message never carries a
/// password, a private key or its passphrase.
impl std::fmt::Debug for ImportedHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = |secret: &Option<String>| secret.as_ref().map(|_| "<redacted>");
        f.debug_struct("ImportedHost")
            .field("label", &self.label)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("identity_file", &self.identity_file)
            .field("is_default_identity", &self.is_default_identity)
            .field("key_pem", &redacted(&self.key_pem))
            .field("key_name", &self.key_name)
            .field("key_passphrase", &redacted(&self.key_passphrase))
            .field("password", &redacted(&self.password))
            .field("os", &self.os)
            .field("group_path", &self.group_path)
            .field("tags", &self.tags)
            .field("startup_snippet", &self.startup_snippet)
            .field("jump", &self.jump)
            .field("forward_agent", &self.forward_agent)
            .field("proxy_command", &self.proxy_command)
            .field("remote_command", &self.remote_command)
            .field("forwards", &self.forwards.len())
            // People keep passwords in the notes.
            .field("notes", &redacted(&self.notes))
            .field("warnings", &self.warnings)
            .field("source", &self.source)
            .finish()
    }
}

/// A saved command a source carries alongside its hosts (Termius export).
#[derive(Debug, Clone)]
pub struct ImportedSnippet {
    pub name: String,
    pub script: String,
}

/// A key a source carries that none of its hosts uses.
#[derive(Clone)]
pub struct ImportedKey {
    pub name: String,
    pub pem: String,
    pub passphrase: Option<String>,
}

impl std::fmt::Debug for ImportedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportedKey")
            .field("name", &self.name)
            .field("pem", &"<redacted>")
            .field(
                "passphrase",
                &self.passphrase.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// Everything one `termius-export` file holds.
#[derive(Debug)]
pub struct TermiusImport {
    pub hosts: Vec<ImportedHost>,
    pub snippets: Vec<ImportedSnippet>,
    pub unused_keys: Vec<ImportedKey>,
    /// Records that were left out, one user-facing line each: what the record
    /// is and why it could not be read.
    pub skipped: Vec<String>,
}

/// Scan every supported source. Order: ssh config first, then PuTTY.
pub fn scan_all() -> Vec<ImportedHost> {
    let mut hosts = scan_ssh_config();
    hosts.extend(scan_putty_sessions());
    hosts
}

pub fn scan_ssh_config() -> Vec<ImportedHost> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let dir = home.join(".ssh");
    let Ok(text) = std::fs::read_to_string(dir.join("config")) else {
        return Vec::new();
    };
    parse_ssh_config(&text, &dir)
}

/// One `Host` or `Match` block and the options seen inside it, in order.
#[derive(Clone)]
struct Block {
    condition: Condition,
    options: Vec<(String, String)>,
}

#[derive(Clone)]
enum Condition {
    Host(Vec<String>),
    /// All of them must hold; none is `Match all`.
    Match(Vec<MatchTerm>),
    /// A `Match` that cannot be decided here, such as `exec` or `user`. It
    /// soaks up its options so they don't leak into neighbors.
    Never,
}

/// `host` or `originalhost` of a `Match` line.
#[derive(Clone)]
struct MatchTerm {
    /// The alias as typed, and not the `HostName` found so far.
    is_original: bool,
    is_negated: bool,
    patterns: Vec<String>,
}

/// Parse ssh config text into importable hosts. Every concrete (non-wildcard)
/// `Host` alias becomes a candidate; its options are resolved with OpenSSH's
/// "first obtained value wins" rule across all blocks whose patterns match the
/// alias, so `Host *` defaults and `Host dev-*` group settings apply. Jump
/// hosts that are no alias of their own come after them.
///
/// A host that names no `IdentityFile` gets the first default key found in
/// `base_dir`, because that is what `ssh` would offer for it.
pub(crate) fn parse_ssh_config(text: &str, base_dir: &Path) -> Vec<ImportedHost> {
    // Options above the first `Host` line apply to every host. This block has
    // to stay first: the first value obtained wins, and those come first.
    let mut blocks = vec![Block {
        condition: Condition::Match(Vec::new()),
        options: Vec::new(),
    }];
    collect_blocks(text, base_dir, 0, &mut blocks);
    let default_identity = find_default_identity(base_dir);

    let mut seen = HashSet::new();
    let mut hosts = Vec::new();
    for block in &blocks {
        let Condition::Host(patterns) = &block.condition else {
            continue;
        };
        for alias in patterns {
            if alias.contains('*') || alias.contains('?') || alias.starts_with('!') {
                continue;
            }
            if !seen.insert(alias.clone()) {
                continue; // first definition wins, like OpenSSH
            }
            hosts.push(ssh_config_host(&blocks, alias, default_identity.as_deref()));
        }
    }
    add_jump_rows(&blocks, default_identity.as_deref(), &mut hosts);
    hosts
}

fn ssh_config_host(blocks: &[Block], alias: &str, default_identity: Option<&Path>) -> ImportedHost {
    let options = resolve_options(blocks, alias);
    let (forwards, warnings) = parse_forwards(&options.forwards);
    ImportedHost {
        is_default_identity: options.identity.is_none() && default_identity.is_some(),
        jump: jump_of(alias, blocks),
        forward_agent: options.forward_agent.unwrap_or(false),
        remote_command: options
            .remote_command
            .as_deref()
            .filter(|command| !command.eq_ignore_ascii_case("none"))
            .map(|command| expand_command(command, &options, alias)),
        forwards,
        warnings,
        host: resolved_hostname(&options, alias),
        identity_file: match options.identity {
            Some(path) => Some(expand_path(&path)),
            None => default_identity.map(Path::to_path_buf),
        },
        proxy_command: options
            .proxy_command
            .filter(|command| !command.eq_ignore_ascii_case("none")),
        ..ImportedHost::new(
            alias.to_string(),
            String::new(),
            options.port.unwrap_or(22),
            options.user,
            ImportSource::SshConfig,
        )
    }
}

/// Makes a row for every jump host that has none yet, and names each hop after its row. An
/// alias that is reached another way by itself, or with another login, gets a second row: its
/// own route must stay as the config has it.
fn add_jump_rows(blocks: &[Block], default_identity: Option<&Path>, hosts: &mut Vec<ImportedHost>) {
    // Rows added below have the routes they need already.
    for index in 0..hosts.len() {
        let Some(ImportedJump::Route(mut route)) = hosts[index].jump.clone() else {
            continue;
        };
        for at in 0..route.len() {
            let (before, rest) = route.split_at_mut(at);
            let hop = &mut rest[0];
            let alias = hop.name.clone();
            hop.name = free_hop_name(hosts, hop, before);
            if hosts.iter().any(|row| row.label == hop.name) {
                continue;
            }
            let jump = (!before.is_empty()).then(|| ImportedJump::Route(before.to_vec()));
            hosts.push(ImportedHost {
                label: hop.name.clone(),
                port: hop.port,
                username: hop.username.clone(),
                jump,
                ..ssh_config_host(blocks, &alias, default_identity)
            });
        }
        hosts[index].jump = Some(ImportedJump::Route(route));
    }
}

/// The label of the row that is this hop, or one that no row has yet: `gate`,
/// `ops@gate:22` for another login or `gate via outer` for another way.
fn free_hop_name(hosts: &[ImportedHost], hop: &JumpTarget, before: &[JumpTarget]) -> String {
    let is_same_login = |row: &ImportedHost| {
        row.host == hop.host && row.port == hop.port && row.username == hop.username
    };
    let is_same_way = |row: &ImportedHost| match &row.jump {
        Some(ImportedJump::Route(route)) => is_same_route(route, before),
        _ => before.is_empty(),
    };
    let row_named = |name: &str| hosts.iter().find(|row| row.label == name);
    let mut name = hop.name.clone();
    if row_named(&name).is_some_and(|row| !is_same_login(row)) {
        let user = hop.username.as_ref().map(|user| format!("{user}@"));
        name = format!("{}{name}:{}", user.unwrap_or_default(), hop.port);
    }
    if row_named(&name).is_some_and(|row| !is_same_way(row)) {
        let via: Vec<&str> = before.iter().map(|hop| hop.name.as_str()).collect();
        name = match via.as_slice() {
            [] => format!("{name} direct"),
            via => format!("{name} via {}", via.join(", ")),
        };
    }
    name
}

fn is_same_route(a: &[JumpTarget], b: &[JumpTarget]) -> bool {
    let places = |route: &[JumpTarget]| -> Vec<(String, u16, Option<String>)> {
        let place = |hop: &JumpTarget| (hop.host.clone(), hop.port, hop.username.clone());
        route.iter().map(place).collect()
    };
    places(a) == places(b)
}

/// The first default key file that exists in `ssh_dir`.
fn find_default_identity(ssh_dir: &Path) -> Option<PathBuf> {
    DEFAULT_IDENTITY_NAMES
        .iter()
        .map(|name| ssh_dir.join(name))
        .find(|path| path.is_file())
}

/// The options that survive for one alias, applying OpenSSH's "first obtained
/// value wins" rule across every block whose patterns match it.
#[derive(Default)]
struct HostOptions {
    hostname: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity: Option<String>,
    proxy_jump: Option<String>,
    forward_agent: Option<bool>,
    proxy_command: Option<String>,
    remote_command: Option<String>,
    /// Unlike the others they add up: every `LocalForward` and its kin that applies.
    forwards: Vec<(ForwardKind, String)>,
}

fn resolve_options(blocks: &[Block], alias: &str) -> HostOptions {
    let mut out = HostOptions::default();
    for block in blocks {
        // `Match host` looks at the HostName found so far, as OpenSSH does.
        if !block_matches(block, alias, &resolved_hostname(&out, alias)) {
            continue;
        }
        for (key, value) in &block.options {
            match key.as_str() {
                "hostname" if out.hostname.is_none() => out.hostname = Some(value.clone()),
                "user" if out.user.is_none() => out.user = Some(value.clone()),
                "port" if out.port.is_none() => {
                    out.port = value.parse::<u16>().ok().filter(|port| *port != 0)
                }
                "identityfile" if out.identity.is_none() => out.identity = Some(value.clone()),
                "proxyjump" if out.proxy_jump.is_none() => out.proxy_jump = Some(value.clone()),
                // "none" turns off one a wildcard block would give; it still wins as the first value.
                "proxycommand" if out.proxy_command.is_none() => {
                    out.proxy_command = Some(value.clone())
                }
                "remotecommand" if out.remote_command.is_none() => {
                    out.remote_command = Some(value.clone())
                }
                // A socket path or variable names another agent than the one
                // flint forwards, so only a plain yes turns it on.
                "forwardagent" if out.forward_agent.is_none() => {
                    out.forward_agent = Some(value.eq_ignore_ascii_case("yes"))
                }
                "localforward" => out.forwards.push((ForwardKind::Local, value.clone())),
                "remoteforward" => out.forwards.push((ForwardKind::Remote, value.clone())),
                "dynamicforward" => out.forwards.push((ForwardKind::Dynamic, value.clone())),
                _ => {}
            }
        }
    }
    out
}

/// `%h` in HostName expands to the alias as typed.
fn resolved_hostname(options: &HostOptions, alias: &str) -> String {
    match &options.hostname {
        Some(hostname) => hostname.replace("%h", alias),
        None => alias.to_string(),
    }
}

/// `%h`, `%n`, `%p` and `%r` of a `RemoteCommand`. The others are about this computer.
fn expand_command(command: &str, options: &HostOptions, alias: &str) -> String {
    let mut expanded = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(at) = rest.find('%') {
        expanded.push_str(&rest[..at]);
        let token = rest[at + 1..].chars().next();
        let value = match token {
            Some('%') => Some("%".to_string()),
            Some('h') => Some(resolved_hostname(options, alias)),
            Some('n') => Some(alias.to_string()),
            Some('p') => Some(options.port.unwrap_or(22).to_string()),
            Some('r') => options.user.clone(),
            _ => None,
        };
        expanded.push_str(value.as_deref().unwrap_or("%"));
        // Every token with a value is one byte long.
        rest = &rest[at + 1 + usize::from(value.is_some())..];
    }
    expanded + rest
}

/// The jump hosts of `alias`, each resolved through the same config, so an
/// alias covered only by a wildcard block (`Host dev-*`) still yields its real
/// address, and one defined further down the file resolves too.
fn jump_of(alias: &str, blocks: &[Block]) -> Option<ImportedJump> {
    let options = resolve_options(blocks, alias);
    let target = JumpTarget {
        name: alias.to_string(),
        host: resolved_hostname(&options, alias),
        port: options.port.unwrap_or(22),
        username: None,
    };
    match jump_route(&target, blocks, 0) {
        Ok(route) if route.is_empty() => None,
        Ok(route) if route.len() > MAX_JUMP_HOSTS => {
            Some(ImportedJump::Unusable(key!("too many jump hosts")))
        }
        Ok(route) => Some(ImportedJump::Route(route)),
        Err(problem) => Some(ImportedJump::Unusable(problem)),
    }
}

/// Everything between here and `target`. As in OpenSSH only the first hop of a list goes by
/// its own `ProxyJump`: the ones after it are reached through the hop before them.
fn jump_route(
    target: &JumpTarget,
    blocks: &[Block],
    depth: usize,
) -> Result<Vec<JumpTarget>, &'static str> {
    // A loop never ends, and the vault takes no longer chain either.
    if depth > MAX_JUMP_HOSTS {
        return Err(key!("jump hosts too deep or in a loop"));
    }
    let value = resolve_options(blocks, &target.name).proxy_jump;
    let value = value.as_deref().map(str::trim).unwrap_or("none");
    if value.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let hops = value.split(',').map(str::trim).filter(|h| !h.is_empty());
    let hops: Option<Vec<JumpTarget>> = hops.map(|hop| jump_target(hop, blocks)).collect();
    let mut hops = hops
        .filter(|hops| !hops.is_empty())
        .ok_or(key!("jump not understood"))?;
    // `Host *` with a `ProxyJump gate` is about gate as well, and means all the others.
    let is_target =
        |hop: &JumpTarget| hop.port == target.port && hop.host.eq_ignore_ascii_case(&target.host);
    if let Some(at) = hops.iter().position(is_target) {
        hops.truncate(at);
    }
    if hops.is_empty() {
        return Ok(hops);
    }
    let mut route = jump_route(&hops[0], blocks, depth + 1)?;
    route.extend(hops);
    Ok(route)
}

fn jump_target(hop: &str, blocks: &[Block]) -> Option<JumpTarget> {
    let hop = hop.strip_prefix("ssh://").unwrap_or(hop);
    let (user, name, port) = split_hop_address(hop)?;
    let options = resolve_options(blocks, &name);
    Some(JumpTarget {
        host: resolved_hostname(&options, &name),
        port: port.filter(|p| *p != 0).or(options.port).unwrap_or(22),
        username: user.or(options.user),
        name,
    })
}

/// The forwards that can be saved, and a line for each one that cannot.
fn parse_forwards(lines: &[(ForwardKind, String)]) -> (Vec<PortForward>, Vec<String>) {
    let mut forwards: Vec<PortForward> = Vec::new();
    let mut skipped = Vec::new();
    for (kind, value) in lines {
        match parse_forward(*kind, value) {
            Ok(forward) => {
                let is_same = |known: &PortForward| {
                    let route = |forward: &PortForward| forward.spec().route_label();
                    route(known) == route(&forward)
                };
                if !forwards.iter().any(is_same) {
                    forwards.push(forward);
                }
            }
            Err(reason) => skipped.push(trf!(
                "forward skipped ({reason}): {value}",
                reason = tr(reason),
                value = value
            )),
        }
    }
    (forwards, skipped)
}

/// `[bind_address:]port host:port`, or the first half alone for `DynamicForward`.
fn parse_forward(kind: ForwardKind, value: &str) -> Result<PortForward, &'static str> {
    const UNKNOWN: &str = key!("not understood");
    let words = split_words(value);
    let (listen, target) = match (kind, words.as_slice()) {
        (ForwardKind::Dynamic, [listen]) => (listen, None),
        (ForwardKind::Remote, [_]) => return Err(key!("SOCKS on the server")),
        (ForwardKind::Local | ForwardKind::Remote, [listen, target]) => (listen, Some(target)),
        _ => return Err(UNKNOWN),
    };
    let is_socket = |place: &str| place.starts_with(['/', '~', '.', '%', '$']);
    if is_socket(listen) || target.is_some_and(|target| is_socket(target)) {
        return Err(key!("Unix socket"));
    }

    let (bind_address, bind_port) = split_place(listen).ok_or(UNKNOWN)?;
    let bind_address = match bind_address {
        // The defaults of the host form.
        None | Some("localhost") if kind == ForwardKind::Remote => "localhost",
        None | Some("localhost") => "127.0.0.1",
        Some("" | "*") => "0.0.0.0",
        Some(address) => address,
    };
    // The server picks the port for a 0. Here nobody would learn which one it is.
    if bind_port == 0 && kind != ForwardKind::Remote {
        return Err(UNKNOWN);
    }
    let (target_host, target_port) = match target {
        None => (String::new(), 0),
        Some(target) => match split_place(target).ok_or(UNKNOWN)? {
            (Some(host), port) if !host.is_empty() && port != 0 => (host.to_string(), port),
            _ => return Err(UNKNOWN),
        },
    };
    let name = match kind {
        ForwardKind::Dynamic => format!("SOCKS {bind_port}"),
        _ => format!("{target_host}:{target_port}"),
    };
    Ok(PortForward {
        id: Uuid::new_v4(),
        name,
        kind,
        bind_address: bind_address.to_string(),
        bind_port,
        target_host,
        target_port,
        auto_start: false,
    })
}

/// `host:port`, `host/port`, `[ipv6]:port` or a port alone.
fn split_place(place: &str) -> Option<(Option<&str>, u16)> {
    if let Some(rest) = place.strip_prefix('[') {
        let (host, port) = rest.split_once(']')?;
        return Some((Some(host), port.strip_prefix([':', '/'])?.parse().ok()?));
    }
    // With a slash the address may be a bare IPv6 one.
    let Some((host, port)) = place.rsplit_once('/').or_else(|| place.split_once(':')) else {
        return Some((None, place.parse().ok()?));
    };
    Some((Some(host), port.parse().ok()?))
}

/// Walk config lines, following `Include` directives, appending `Host` blocks.
fn collect_blocks(text: &str, base_dir: &Path, depth: u32, blocks: &mut Vec<Block>) {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = split_directive(line) else {
            continue;
        };

        match key.as_str() {
            "host" => {
                blocks.push(Block {
                    condition: Condition::Host(value.split_whitespace().map(unquote).collect()),
                    options: Vec::new(),
                });
            }
            "match" => {
                blocks.push(Block {
                    condition: parse_match(&value),
                    options: Vec::new(),
                });
            }
            "include" if depth < MAX_INCLUDE_DEPTH => {
                let condition_before = blocks.last().map(|block| block.condition.clone());
                let count_before = blocks.len();
                for part in value.split_whitespace() {
                    for path in resolve_include(&unquote(part), base_dir) {
                        if let Ok(included) = std::fs::read_to_string(&path) {
                            collect_blocks(&included, base_dir, depth + 1, blocks);
                        }
                    }
                }
                // A `Host` line inside the included file ends with that file.
                // Reopen the block the `Include` sat in, so the options after
                // it do not land in the included file's last block.
                let condition_before = condition_before.filter(|_| blocks.len() > count_before);
                if let Some(condition) = condition_before {
                    blocks.push(Block {
                        condition,
                        options: Vec::new(),
                    });
                }
            }
            _ => {
                // Never empty in practice: `parse_ssh_config` seeds the list
                // with the global block.
                // A command keeps its quotes: they are the shell's. A forward has two values.
                let value = match key.as_str() {
                    "proxycommand" | "remotecommand" => value,
                    "localforward" | "remoteforward" | "dynamicforward" => value,
                    _ => unquote(&value),
                };
                if let Some(block) = blocks.last_mut() {
                    block.options.push((key, value));
                }
            }
        }
    }
}

/// Split `Key Value`, `Key=Value`, or `Key = Value` into a lowercase key and
/// the raw value.
fn split_directive(line: &str) -> Option<(String, String)> {
    let pos = line.find(|c: char| c == '=' || c.is_whitespace())?;
    let key = line[..pos].to_ascii_lowercase();
    let value = line[pos..].trim_start_matches(|c: char| c == '=' || c.is_whitespace());
    if key.is_empty() || value.is_empty() {
        return None;
    }
    Some((key, value.trim().to_string()))
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

/// The words of a line as OpenSSH cuts them: at spaces and at one `=`, quotes hold a word
/// together, and a `#` starts a comment.
fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() && !rest.starts_with('#') {
        let (word, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => {
                let end = rest.find(|c: char| c == '=' || c.is_whitespace());
                rest.split_at(end.unwrap_or(rest.len()))
            }
        };
        words.push(word.to_string());
        rest = after.trim_start();
        rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    }
    words
}

/// Only what the config alone can answer. `exec` would run a command, and the rest depends on
/// the user, the network or how `ssh` was started.
fn parse_match(value: &str) -> Condition {
    let mut words = split_words(value).into_iter();
    let mut terms = Vec::new();
    let mut is_all = false;
    while let Some(word) = words.next() {
        let word = word.to_ascii_lowercase();
        let subject = word.strip_prefix('!').unwrap_or(&word);
        match subject {
            "all" if word == "all" => is_all = true,
            "host" | "originalhost" => {
                let Some(patterns) = words.next() else {
                    return Condition::Never;
                };
                terms.push(MatchTerm {
                    is_original: subject == "originalhost",
                    is_negated: word.starts_with('!'),
                    // OpenSSH compares these without case.
                    patterns: patterns
                        .split(',')
                        .map(|pattern| pattern.trim().to_lowercase())
                        .collect(),
                });
            }
            _ => return Condition::Never,
        }
    }
    // `all` stands alone, and a `Match` with nothing after it is a mistake.
    if is_all != terms.is_empty() {
        return Condition::Never;
    }
    Condition::Match(terms)
}

/// Does this block apply to `alias`, which goes to `hostname` as far as is known?
fn block_matches(block: &Block, alias: &str, hostname: &str) -> bool {
    match &block.condition {
        Condition::Never => false,
        Condition::Host(patterns) => patterns_match(patterns, alias),
        Condition::Match(terms) => terms.iter().all(|term| {
            let name = if term.is_original { alias } else { hostname };
            patterns_match(&term.patterns, &name.to_lowercase()) != term.is_negated
        }),
    }
}

/// Any negated pattern that matches is a veto; otherwise any positive match accepts.
fn patterns_match(patterns: &[String], name: &str) -> bool {
    let mut positive = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if glob_match(negated, name) {
                return false;
            }
        } else if glob_match(pattern, name) {
            positive = true;
        }
    }
    positive
}

/// Minimal glob: `*` = any run (including empty), `?` = any single char.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // Classic two-pointer with backtracking on the last `*`.
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut star_ti) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Resolve an `Include` operand: `~` and `%d` expand to home, bare relative
/// paths are relative to `~/.ssh`, and `*` or `?` in any part of the path globs.
fn resolve_include(operand: &str, base_dir: &Path) -> Vec<PathBuf> {
    let expanded = expand_path(operand);
    let path = if expanded.is_absolute() {
        expanded
    } else {
        base_dir.join(expanded)
    };

    let mut matches = vec![PathBuf::new()];
    for component in path.components() {
        let part = component.as_os_str().to_string_lossy();
        if !part.contains(['*', '?']) {
            for found in &mut matches {
                found.push(component);
            }
            continue;
        }
        matches = matches
            .iter()
            .flat_map(|dir| matching_entries(dir, &part))
            .collect();
    }
    matches.sort();
    matches
}

/// The entries of `dir` whose names match the glob `pattern`.
fn matching_entries(dir: &Path, pattern: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|name| glob_match(pattern, &name.to_string_lossy()))
        })
        .collect()
}

/// Expand a leading `~/` or `%d/` to the home directory. `~alice/key` is
/// another user's home, which we cannot resolve, so it is left as written.
pub(crate) fn expand_path(p: &str) -> PathBuf {
    let p = p.trim();
    for prefix in ["~", "%d"] {
        let Some(rest) = p.strip_prefix(prefix) else {
            continue;
        };
        if !rest.is_empty() && !rest.starts_with(['/', '\\']) {
            continue;
        }
        if let Some(home) = dirs::home_dir() {
            return home.join(rest.trim_start_matches(['/', '\\']));
        }
    }
    PathBuf::from(p)
}

/// The `termius-export` format, version 1. It is flint's own format:
/// Termius has no export, so no file made by Termius is read here. A file
/// looks like this:
///
/// ```json
/// {
///   "format": "termius-export",
///   "version": 1,
///   "groups":   [{"id": "g1", "name": "infra", "parent_id": null}],
///   "tags":     [{"id": "t1", "name": "prod"}],
///   "keys":     [{"id": "k1", "name": "id_ed25519", "pem": "-----BEGIN ...", "passphrase": null}],
///   "snippets": [{"id": "s1", "name": "tail syslog", "script": "tail -f /var/log/syslog"}],
///   "hosts": [{
///     "label": "web-1", "host": "203.0.113.10", "port": 22, "username": "deploy",
///     "os": "ubuntu", "group": "g1", "tags": ["t1"], "startup_snippet": "s1",
///     "auth": {"method": "key", "key_id": "k1", "password": null}
///   }]
/// }
/// ```
///
/// `format` and `version` are required. Every list may be missing or `null`. Hosts point
/// at groups, tags, keys and snippets by `id`; a group points at its parent
/// folder with `parent_id`. `auth.method` is `"key"`, `"password"` or
/// `"none"`, and a missing `auth` means `"none"`. In a record only `id` (and
/// `pem` for a key, `host` for a host) is required. Unknown fields are ignored.
///
/// The lists are kept as raw values so each record is read on its own: one
/// broken record is skipped and the rest of the file still imports.
#[derive(Deserialize)]
struct TermiusExport {
    format: String,
    version: u32,
    #[serde(default, deserialize_with = "termius_list")]
    groups: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "termius_list")]
    tags: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "termius_list")]
    keys: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "termius_list")]
    snippets: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "termius_list")]
    hosts: Vec<serde_json::Value>,
}

/// A list that is `null` in the file reads as an empty one, like a missing list.
fn termius_list<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<serde_json::Value>, D::Error> {
    Ok(Option::<Vec<serde_json::Value>>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct TermiusGroup {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    parent_id: Option<String>,
}

#[derive(Deserialize)]
struct TermiusTag {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct TermiusKey {
    id: String,
    #[serde(default)]
    name: String,
    pem: String,
    #[serde(default)]
    passphrase: Option<String>,
}

#[derive(Deserialize)]
struct TermiusSnippet {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    script: String,
}

#[derive(Deserialize)]
struct TermiusHost {
    #[serde(default)]
    label: String,
    host: String,
    #[serde(default = "default_ssh_port")]
    port: u16,
    #[serde(default)]
    username: String,
    #[serde(default)]
    os: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    startup_snippet: Option<String>,
    /// Missing or `null` means no stored credentials.
    #[serde(default)]
    auth: Option<TermiusAuth>,
}

fn default_ssh_port() -> u16 {
    22
}

#[derive(Deserialize)]
struct TermiusAuth {
    #[serde(default)]
    method: String, // "key" | "password" | "none"
    #[serde(default)]
    key_id: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

/// Parse a `termius-export` JSON file into importable hosts and snippets. The
/// returned error string is user-facing (shown in the import dialog).
///
/// Only a file that is not a `termius-export` at all is an error. A record
/// that cannot be read is left out and named in [`TermiusImport::skipped`].
pub fn parse_termius_export(text: &str) -> Result<TermiusImport, String> {
    // Windows tools often write a byte order mark, which serde_json rejects.
    let text = text.trim_start_matches('\u{feff}');
    let export: TermiusExport = serde_json::from_str(text).map_err(termius_file_error)?;
    if export.format != "termius-export" {
        return Err(trf!(
            "unexpected format \"{format}\", expected a termius-export file",
            format = export.format
        ));
    }
    if export.version != 1 {
        return Err(trf!(
            "unsupported termius-export version {version}",
            version = export.version
        ));
    }

    let mut skipped = Vec::new();
    let group_records: Vec<TermiusGroup> =
        termius_records(key!("group {name} ({error})"), export.groups, &mut skipped);
    let tag_records: Vec<TermiusTag> =
        termius_records(key!("tag {name} ({error})"), export.tags, &mut skipped);
    let key_records: Vec<TermiusKey> = termius_records(
        key!("key {name} ({error}; hosts that use it are imported without a key)"),
        export.keys,
        &mut skipped,
    );
    let snippet_records: Vec<TermiusSnippet> = termius_records(
        key!("snippet {name} ({error})"),
        export.snippets,
        &mut skipped,
    );
    let host_records: Vec<TermiusHost> =
        termius_records(key!("host {name} ({error})"), export.hosts, &mut skipped);

    // Hosts point at snippets by id, but a host carries the name, as it does
    // for groups and tags, so the dialog resolves everything against the vault
    // by name.
    let snippet_names: HashMap<&str, &str> = snippet_records
        .iter()
        .filter(|s| !s.name.trim().is_empty() && !s.script.trim().is_empty())
        .map(|s| (s.id.as_str(), s.name.trim()))
        .collect();
    for record in &snippet_records {
        if !snippet_names.contains_key(record.id.as_str()) {
            let name = Some(record.name.trim())
                .filter(|n| !n.is_empty())
                .unwrap_or(&record.id);
            skipped.push(trf!(
                "snippet \"{name}\" (no name or no script)",
                name = name
            ));
        }
    }
    let snippets: Vec<ImportedSnippet> = snippet_records
        .iter()
        .filter(|s| snippet_names.contains_key(s.id.as_str()))
        .map(|s| ImportedSnippet {
            name: s.name.trim().to_string(),
            script: s.script.clone(),
        })
        .collect();

    let lookup = TermiusLookup {
        groups: group_records.iter().map(|g| (g.id.as_str(), g)).collect(),
        tags: tag_records
            .iter()
            .map(|t| (t.id.as_str(), t.name.as_str()))
            .collect(),
        keys: key_records.iter().map(|k| (k.id.as_str(), k)).collect(),
        snippet_names,
    };

    let mut hosts = Vec::new();
    let mut used_keys = HashSet::new();
    for record in &host_records {
        if record.host.trim().is_empty() {
            let label = record.label.trim();
            skipped.push(if label.is_empty() {
                tr("host without a label (no address)").to_string()
            } else {
                trf!("host \"{label}\" (no address)", label = label)
            });
            continue;
        }
        used_keys.extend(used_key_id(record));
        hosts.push(termius_host(record, &lookup));
    }
    Ok(TermiusImport {
        hosts,
        snippets,
        unused_keys: unused_keys(&key_records, &used_keys),
        skipped,
    })
}

/// Why the file as a whole was refused: broken JSON, or JSON of another shape.
fn termius_file_error(error: serde_json::Error) -> String {
    use serde_json::error::Category;
    match error.classify() {
        Category::Syntax | Category::Eof | Category::Io => {
            trf!("not valid JSON ({error})", error = error)
        }
        Category::Data => trf!("not a termius-export file ({error})", error = error),
    }
}

/// Read each record of one list on its own. A record that does not fit is
/// named in `skipped` by `line`, which takes its name and the error, and left out.
fn termius_records<T: serde::de::DeserializeOwned>(
    line: &'static str,
    records: Vec<serde_json::Value>,
    skipped: &mut Vec<String>,
) -> Vec<T> {
    let mut parsed = Vec::new();
    for (index, record) in records.into_iter().enumerate() {
        let name = termius_record_name(&record, index);
        match serde_json::from_value::<T>(record) {
            Ok(value) => parsed.push(value),
            Err(error) => skipped.push(trf!(line, name = name, error = error)),
        }
    }
    parsed
}

/// How to call a record that failed to parse: the first of its label, name,
/// address or id that is there, in quotes, or its position in the list.
fn termius_record_name(record: &serde_json::Value, index: usize) -> String {
    ["label", "name", "host", "id"]
        .iter()
        .filter_map(|field| record.get(field)?.as_str())
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(|text| trf!("\"{name}\"", name = text))
        .unwrap_or_else(|| format!("#{}", index + 1))
}

/// The tables, keyed by id, that a host is resolved against.
struct TermiusLookup<'a> {
    groups: HashMap<&'a str, &'a TermiusGroup>,
    tags: HashMap<&'a str, &'a str>,
    keys: HashMap<&'a str, &'a TermiusKey>,
    snippet_names: HashMap<&'a str, &'a str>,
}

/// The key a host logs in with. A `key_id` next to another method is not used.
fn used_key_id(record: &TermiusHost) -> Option<&str> {
    let auth = record.auth.as_ref().filter(|auth| auth.method == "key")?;
    auth.key_id.as_deref()
}

fn unused_keys(records: &[TermiusKey], used: &HashSet<&str>) -> Vec<ImportedKey> {
    records
        .iter()
        .filter(|key| !used.contains(key.id.as_str()) && !key.pem.trim().is_empty())
        .map(|key| ImportedKey {
            name: Some(&key.name)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(&key.id)
                .clone(),
            pem: key.pem.clone(),
            passphrase: key.passphrase.clone(),
        })
        .collect()
}

fn termius_host(record: &TermiusHost, lookup: &TermiusLookup) -> ImportedHost {
    // `method` is the recommended auth; password is reported independently
    // and kept as a fallback either way.
    let auth = record.auth.as_ref();
    let key = used_key_id(record).and_then(|id| lookup.keys.get(id));
    let password = auth
        .and_then(|auth| auth.password.clone())
        .filter(|p| !p.is_empty());

    let group_path = record
        .group
        .as_deref()
        .map(|id| termius_group_path(id, &lookup.groups))
        .unwrap_or_default();
    let tags: Vec<String> = record
        .tags
        .iter()
        .filter_map(|id| lookup.tags.get(id.as_str()))
        .filter(|name| !name.trim().is_empty())
        .map(|name| name.trim().to_string())
        .collect();
    let startup_snippet = record
        .startup_snippet
        .as_deref()
        .and_then(|id| lookup.snippet_names.get(id))
        .map(|name| name.to_string());

    ImportedHost {
        key_pem: key.map(|k| k.pem.clone()),
        key_name: key.map(|k| k.name.clone()).filter(|n| !n.trim().is_empty()),
        key_passphrase: key.and_then(|k| k.passphrase.clone()),
        password,
        os: record.os.clone().filter(|os| !os.trim().is_empty()),
        group_path,
        tags,
        startup_snippet,
        ..ImportedHost::new(
            record.label.trim().to_string(),
            record.host.trim().to_string(),
            record.port,
            Some(record.username.trim().to_string()).filter(|u| !u.is_empty()),
            ImportSource::Termius,
        )
    }
}

/// Folder path for a group id, outermost first. Skips blank names; stops on
/// dangling references or cycles.
fn termius_group_path(id: &str, groups: &HashMap<&str, &TermiusGroup>) -> Vec<String> {
    let mut path = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = Some(id);
    while let Some(gid) = cursor {
        // A group met twice is a cycle in the file.
        if !seen.insert(gid) {
            break;
        }
        let Some(group) = groups.get(gid) else { break };
        // Walked inner to outer and reversed below, so the parts of a
        // "a/b" name go in backwards too.
        let parts = group
            .name
            .split('/')
            .map(str::trim)
            .filter(|part| !part.is_empty());
        path.extend(parts.rev().map(str::to_string));
        cursor = group.parent_id.as_deref();
    }
    path.reverse();
    path
}

#[cfg(windows)]
pub fn scan_putty_sessions() -> Vec<ImportedHost> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(sessions) = hkcu.open_subkey("Software\\SimonTatham\\PuTTY\\Sessions") else {
        return Vec::new();
    };

    let mut hosts = Vec::new();
    for name in sessions.enum_keys().flatten() {
        let Ok(session) = sessions.open_subkey(&name) else {
            continue;
        };

        let protocol: String = session.get_value("Protocol").unwrap_or_default();
        if !protocol.is_empty() && protocol != "ssh" {
            continue;
        }
        let mut host: String = session.get_value("HostName").unwrap_or_default();
        if host.trim().is_empty() {
            continue; // "Default Settings" and other host-less sessions
        }
        let mut username: String = session.get_value("UserName").unwrap_or_default();
        // PuTTY accepts user@host in the HostName box.
        if let Some((u, h)) = split_putty_user_host(&host) {
            if username.is_empty() {
                username = u.to_string();
            }
            host = h.to_string();
        }
        let port: u32 = session.get_value("PortNumber").unwrap_or(22);

        // Named "public", but it is the session's private .ppk; the vault converts it.
        let key_file: String = session.get_value("PublicKeyFile").unwrap_or_default();
        let key_file = key_file.trim();
        hosts.push(ImportedHost {
            identity_file: (!key_file.is_empty()).then(|| PathBuf::from(key_file)),
            ..ImportedHost::new(
                percent_decode(&name),
                host.trim().to_string(),
                u16::try_from(port).unwrap_or(22),
                (!username.trim().is_empty()).then(|| username.trim().to_string()),
                ImportSource::Putty,
            )
        });
    }
    hosts
}

#[cfg(not(windows))]
pub fn scan_putty_sessions() -> Vec<ImportedHost> {
    Vec::new()
}

/// The last `@` splits: a user name may hold one (`alice@corp.com@srv`), a host cannot.
#[cfg(any(windows, test))]
fn split_putty_user_host(host: &str) -> Option<(&str, &str)> {
    host.rsplit_once('@')
}

/// PuTTY percent-encodes session names in the registry ("my%20server").
#[cfg(any(windows, test))]
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // Taken from the bytes: a `&str` slice panics when the two bytes
        // after `%` end inside a multi-byte character.
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok());
        let escaped = hex.filter(|_| bytes[i] == b'%');
        if let Some(byte) = escaped.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<ImportedHost> {
        parse_ssh_config(text, Path::new("."))
    }

    /// The single jump target of the first parsed host.
    fn jump_of(text: &str) -> JumpTarget {
        match parse(text).remove(0).jump {
            Some(ImportedJump::Route(mut route)) if route.len() == 1 => route.remove(0),
            other => panic!("expected a single jump host, got {other:?}"),
        }
    }

    #[test]
    fn proxy_jump_user_host_port() {
        let target = jump_of("Host web\n  ProxyJump ops@gate.example.com:2222\n");
        assert_eq!(target.name, "gate.example.com");
        assert_eq!(target.host, "gate.example.com");
        assert_eq!(target.port, 2222);
        assert_eq!(target.username.as_deref(), Some("ops"));
    }

    #[test]
    fn proxy_jump_bare_host_defaults_to_port_22() {
        let target = jump_of("Host web\n  ProxyJump gate.example.com\n");
        assert_eq!(target.host, "gate.example.com");
        assert_eq!(target.port, 22);
        assert_eq!(target.username, None);
    }

    #[test]
    fn proxy_jump_bracketed_ipv6_with_port() {
        let target = jump_of("Host web\n  ProxyJump ops@[2001:db8::1]:2222\n");
        assert_eq!(target.host, "2001:db8::1");
        assert_eq!(target.port, 2222);
        assert_eq!(target.username.as_deref(), Some("ops"));
    }

    /// The trap: the closing bracket ends the address, so there is no port to
    /// split off. Splitting on the last colon would leave "2001:db8:".
    #[test]
    fn proxy_jump_bracketed_ipv6_without_port() {
        let target = jump_of("Host web\n  ProxyJump [2001:db8::1]\n");
        assert_eq!(target.host, "2001:db8::1");
        assert_eq!(target.port, 22);
    }

    #[test]
    fn proxy_jump_unbracketed_ipv6_has_no_port() {
        let target = jump_of("Host web\n  ProxyJump 2001:db8::1\n");
        assert_eq!(target.host, "2001:db8::1");
        assert_eq!(target.port, 22);
    }

    /// No `Host` line names the hop literally. Only a wildcard block covers
    /// it, so its address comes from that block.
    #[test]
    fn proxy_jump_alias_resolved_through_a_wildcard_block() {
        let target = jump_of(
            "Host web\n  ProxyJump dev-gate\n\nHost dev-*\n  HostName %h.example.net\n  \
             User admin\n  Port 2022\n",
        );
        assert_eq!(target.name, "dev-gate");
        assert_eq!(target.host, "dev-gate.example.net");
        assert_eq!(target.port, 2022);
        assert_eq!(target.username.as_deref(), Some("admin"));
    }

    #[test]
    fn proxy_command_is_kept_as_written_and_none_means_none() {
        let hosts = parse(
            "Host a\n  ProxyCommand sh -c \"nc %h %p\"\n\nHost b\n  ProxyCommand none\n\n\
             Host c\n\nHost *\n  ProxyCommand cloudflared access ssh --hostname %h\n",
        );
        let commands: Vec<(&str, Option<&str>)> = hosts
            .iter()
            .map(|h| (h.label.as_str(), h.proxy_command.as_deref()))
            .collect();
        assert_eq!(
            commands,
            [
                ("a", Some("sh -c \"nc %h %p\"")),
                ("b", None),
                ("c", Some("cloudflared access ssh --hostname %h")),
            ]
        );
    }

    #[test]
    fn forward_agent_is_on_only_for_a_plain_yes_and_the_first_value_wins() {
        let hosts = parse(
            "Host a\n  ForwardAgent yes\n\nHost b\n  ForwardAgent no\n\n\
             Host c\n  ForwardAgent /tmp/other.sock\n\nHost d\n\n\
             Host e\n  ForwardAgent no\n\nHost *\n  ForwardAgent Yes\n",
        );
        let on: Vec<(&str, bool)> = hosts
            .iter()
            .map(|h| (h.label.as_str(), h.forward_agent))
            .collect();
        assert_eq!(
            on,
            [
                ("a", true),
                ("b", false),
                ("c", false),
                ("d", true),
                ("e", false)
            ]
        );
    }

    /// The hop is defined after the host that references it.
    #[test]
    fn proxy_jump_forward_reference() {
        let target = jump_of(
            "Host web\n  ProxyJump gate\n\nHost gate\n  HostName gate.internal\n  Port 2200\n",
        );
        assert_eq!(target.host, "gate.internal");
        assert_eq!(target.port, 2200);
    }

    /// An explicit port on the ProxyJump beats the alias's own `Port`.
    #[test]
    fn proxy_jump_explicit_port_beats_the_alias_port() {
        let target = jump_of(
            "Host web\n  ProxyJump gate:2020\n\nHost gate\n  HostName gate.internal\n  \
             Port 2200\n",
        );
        assert_eq!(target.port, 2020);
    }

    /// Label, address and the names on the way, for every row.
    fn routes(text: &str) -> Vec<(String, String, String)> {
        let row = |host: ImportedHost| {
            let route = match &host.jump {
                None => "direct".to_string(),
                Some(ImportedJump::Unusable(reason)) => reason.to_string(),
                Some(ImportedJump::Route(route)) => {
                    let names: Vec<&str> = route.iter().map(|hop| hop.name.as_str()).collect();
                    names.join(",")
                }
            };
            let user = host.username.map(|user| format!("{user}@"));
            let address = format!("{}{}:{}", user.unwrap_or_default(), host.host, host.port);
            (host.label, address, route)
        };
        parse(text).into_iter().map(row).collect()
    }

    fn assert_routes(text: &str, expected: &[(&str, &str, &str)]) {
        let found = routes(text);
        let found: Vec<(&str, &str, &str)> = found
            .iter()
            .map(|(label, address, route)| (label.as_str(), address.as_str(), route.as_str()))
            .collect();
        assert_eq!(found, expected, "for {text:?}");
    }

    #[test]
    fn a_list_of_jump_hosts_becomes_a_chain_of_rows() {
        assert_routes(
            "Host web\n  ProxyJump one, ops@two:2222\n",
            &[
                ("web", "web:22", "one,two"),
                ("one", "one:22", "direct"),
                ("two", "ops@two:2222", "one"),
            ],
        );
    }

    /// `three` is direct for everyone else, so the chain gets a row of its own.
    #[test]
    fn an_alias_reached_another_way_keeps_its_own_route() {
        assert_routes(
            "Host web\n  ProxyJump one,three\n\nHost three\n  HostName 10.0.0.3\n",
            &[
                ("web", "web:22", "one,three via one"),
                ("three", "10.0.0.3:22", "direct"),
                ("one", "one:22", "direct"),
                ("three via one", "10.0.0.3:22", "one"),
            ],
        );
        assert_routes(
            "Host web\n  ProxyJump ops@gate\n\nHost gate\n  User admin\n",
            &[
                ("web", "web:22", "ops@gate:22"),
                ("gate", "admin@gate:22", "direct"),
                ("ops@gate:22", "ops@gate:22", "direct"),
            ],
        );
    }

    #[test]
    fn a_jump_host_with_a_jump_host_of_its_own_is_followed() {
        assert_routes(
            "Host web\n  ProxyJump inner\n\nHost inner\n  ProxyJump outer\n\nHost outer\n",
            &[
                ("web", "web:22", "outer,inner"),
                ("inner", "inner:22", "outer"),
                ("outer", "outer:22", "direct"),
            ],
        );
        // Only the first of a list goes by its own ProxyJump, as in OpenSSH.
        assert_routes(
            "Host web\n  ProxyJump a,b\n\nHost b\n  ProxyJump c\n\nHost c\n",
            &[
                ("web", "web:22", "a,b via a"),
                ("b", "b:22", "c"),
                ("c", "c:22", "direct"),
                ("a", "a:22", "direct"),
                ("b via a", "b:22", "a"),
            ],
        );
    }

    #[test]
    fn jump_hosts_in_a_loop_or_too_deep_are_reported() {
        const LOOP: &str = "jump hosts too deep or in a loop";
        assert_routes(
            "Host a\n  ProxyJump b\n\nHost b\n  ProxyJump a\n",
            &[("a", "a:22", LOOP), ("b", "b:22", LOOP)],
        );
        assert_routes(
            "Host a\n  ProxyJump b,c,d,e,f\n",
            &[("a", "a:22", "too many jump hosts")],
        );
        // As many as the vault takes.
        let longest = routes("Host a\n  ProxyJump b,c,d,e\n");
        assert_eq!(longest[0].2, "b,c,d,e");
        assert_eq!(longest.len(), MAX_JUMP_HOSTS + 1);
    }

    /// `Host *` covers the bastion too. That is no loop: everyone writes it like this.
    #[test]
    fn a_bastion_for_all_hosts_is_itself_direct() {
        assert_routes(
            "Host web\n\nHost gate\n  HostName 10.0.0.1\n\nHost *\n  ProxyJump gate\n",
            &[("web", "web:22", "gate"), ("gate", "10.0.0.1:22", "direct")],
        );
    }

    #[test]
    fn match_host_looks_at_the_address_and_originalhost_at_the_alias() {
        let hosts = parse(
            "Host web\n  HostName web.example.com\n\nHost db\n\n\
             Match host *.EXAMPLE.com\n  User by-address\n\n\
             Match originalhost db,cache\n  User by-alias\n\n\
             Match host web\n  Port 1\n\nMatch all\n  Port 2200\n",
        );
        let logins: Vec<(Option<&str>, u16)> = hosts
            .iter()
            .map(|host| (host.username.as_deref(), host.port))
            .collect();
        assert_eq!(
            logins,
            [(Some("by-address"), 2200), (Some("by-alias"), 2200)]
        );
    }

    #[test]
    fn match_patterns_are_negated_and_combined() {
        let port = |condition: &str| {
            let text = format!("Host web\n  HostName web.lan\n\nMatch {condition}\n  Port 7\n");
            parse(&text)[0].port
        };
        for condition in [
            "host web.lan",
            "host=web.lan",
            "host \"*.lan,*.net\"",
            "host *.lan originalhost web",
            "!host *.net",
            "host web.lan # exec nothing",
            "ALL",
        ] {
            assert_eq!(port(condition), 7, "{condition}");
        }
        for condition in [
            "host *.lan,!web.*",
            "host !*.net",
            "!host *.lan",
            "host *.lan originalhost db",
            "host",
            "all host web.lan",
            "!all",
            "exec true",
            "host web.lan exec \"true\"",
            "user root",
            "final host web.lan",
            "localuser * host web.lan",
        ] {
            assert_eq!(port(condition), 22, "{condition}");
        }
    }

    #[test]
    fn match_exec_runs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("ran");
        parse(&format!(
            "Host web\n\nMatch exec \"touch {}\"\n  Port 7\n",
            mark.display()
        ));
        assert!(!mark.exists());
    }

    #[test]
    fn an_include_in_a_match_block_goes_on_in_that_block() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("extra"), "Host inner\n").unwrap();
        let text = "Host web\n\nMatch host web\n  Include extra\n  Port 7\n";
        let hosts = parse_ssh_config(text, dir.path());
        let ports: Vec<(&str, u16)> = hosts.iter().map(|h| (h.label.as_str(), h.port)).collect();
        assert_eq!(ports, [("web", 7), ("inner", 22)]);
    }

    #[test]
    fn a_remote_command_is_kept_as_written_with_its_tokens_filled_in() {
        let command = |line: &str| {
            let text = format!("Host web\n  HostName 10.0.0.1\n  RemoteCommand {line}\n");
            parse(&text).remove(0).remote_command
        };
        assert_eq!(
            command("tmux new -A -s \"main\"").as_deref(),
            Some("tmux new -A -s \"main\"")
        );
        assert_eq!(
            command("echo %n %h:%p 100%% %r %d é%").as_deref(),
            Some("echo web 10.0.0.1:22 100% %r %d é%")
        );
        assert_eq!(command("none"), None);
    }

    #[test]
    fn forwards_add_up_from_every_block_and_wait_to_be_started() {
        let host = parse(
            "Host web\n  LocalForward 8080 localhost:80\n  RemoteForward 9000 10.0.0.5:90\n\n\
             Host *\n  DynamicForward 1080\n  LocalForward 8080 localhost:80\n",
        )
        .remove(0);
        let routes: Vec<String> = host
            .forwards
            .iter()
            .map(|forward| forward.spec().route_label())
            .collect();
        assert_eq!(
            routes,
            [
                "127.0.0.1:8080 → localhost:80",
                "localhost:9000 ← 10.0.0.5:90",
                "SOCKS5 on 127.0.0.1:1080",
            ]
        );
        assert!(host.forwards.iter().all(|forward| !forward.auto_start));
        assert_eq!(host.warnings, Vec::<String>::new());
    }

    #[test]
    fn forward_addresses_come_in_many_forms() {
        use ForwardKind::{Dynamic, Local, Remote};
        let route = |kind, value| {
            let forward = parse_forward(kind, value)?;
            Ok::<_, &str>((
                format!("{}|{}", forward.bind_address, forward.bind_port),
                format!("{}|{}", forward.target_host, forward.target_port),
            ))
        };
        for (value, bind, target) in [
            ("0.0.0.0:80 db:5432", "0.0.0.0|80", "db|5432"),
            ("*:80 db:5432", "0.0.0.0|80", "db|5432"),
            (":80 db:5432", "0.0.0.0|80", "db|5432"),
            ("localhost:80 db:5432", "127.0.0.1|80", "db|5432"),
            ("[::1]:80 [2001:db8::1]:5432", "::1|80", "2001:db8::1|5432"),
            ("::1/80 2001:db8::1/5432", "::1|80", "2001:db8::1|5432"),
            ("10.0.0.1/80 db/5432", "10.0.0.1|80", "db|5432"),
            ("\"80\" \"db:5432\" # why", "127.0.0.1|80", "db|5432"),
        ] {
            let expected = Ok((bind.to_string(), target.to_string()));
            assert_eq!(route(Local, value), expected, "{value}");
        }
        assert_eq!(route(Dynamic, "*:1080").unwrap().0, "0.0.0.0|1080");
        assert_eq!(route(Remote, "0 db:1").unwrap().0, "localhost|0");
        for (kind, value) in [
            (Local, "80"),
            (Local, "0 db:1"),
            (Local, "80 db"),
            (Local, "80 db:0"),
            (Local, "80 :1"),
            (Local, "80 db:70000"),
            (Local, "80 [::1:1"),
            (Local, "::1:80 db:1"),
            (Local, "80 db:1 more"),
            (Local, ""),
            (Dynamic, "1080 db:1"),
            (Dynamic, "x"),
        ] {
            assert_eq!(route(kind, value), Err("not understood"), "{value}");
        }
    }

    #[test]
    fn forwards_that_cannot_be_saved_are_named() {
        let host = parse(
            "Host web\n  LocalForward /tmp/a.sock db:1\n  LocalForward 80 ~/b.sock\n  \
             RemoteForward 1080\n",
        )
        .remove(0);
        assert!(host.forwards.is_empty());
        assert_eq!(
            host.warnings,
            [
                "forward skipped (Unix socket): /tmp/a.sock db:1",
                "forward skipped (Unix socket): 80 ~/b.sock",
                "forward skipped (SOCKS on the server): 1080",
            ]
        );
    }

    #[test]
    fn a_config_with_anything_in_it_does_not_panic() {
        let text = "Host a é*\nMatch host \"é,!\nProxyJump a@[::1]:2,é\nRemoteCommand %é%\n\
                    LocalForward [é]:1 \"é\nDynamicForward é/\nInclude \"\n=\nMatch =\n";
        for end in (0..=text.len()).filter(|end| text.is_char_boundary(*end)) {
            parse(&text[..end]);
            parse(&text[end..]);
        }
    }

    /// A hop we cannot split is not the same as "no ProxyJump": dropping it
    /// would import the host as a direct connection and say nothing.
    #[test]
    fn proxy_jump_that_cannot_be_split_is_reported_not_dropped() {
        for value in ["gate:", "gate:70000", "gate:22x", "[2001:db8::1", "user@"] {
            let host = parse(&format!("Host web\n  ProxyJump {value}\n")).remove(0);
            assert_eq!(
                host.jump,
                Some(ImportedJump::Unusable("jump not understood")),
                "for {value:?}",
            );
        }
    }

    #[test]
    fn proxy_jump_none_means_direct() {
        assert_eq!(parse("Host web\n  ProxyJump none\n").remove(0).jump, None);
        assert_eq!(
            parse("Host web\n  HostName web.internal\n").remove(0).jump,
            None
        );
    }

    /// A `Host *` block supplies ProxyJump for every host that has none.
    #[test]
    fn proxy_jump_inherited_from_a_wildcard_block() {
        let target = jump_of("Host web\n\nHost *\n  ProxyJump gate.example.com\n");
        assert_eq!(target.host, "gate.example.com");
    }

    #[test]
    fn basic_host_block() {
        let hosts = parse("Host web\n  HostName web.example.com\n  User deploy\n  Port 2222\n");
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].label, "web");
        assert_eq!(hosts[0].host, "web.example.com");
        assert_eq!(hosts[0].username.as_deref(), Some("deploy"));
        assert_eq!(hosts[0].port, 2222);
    }

    #[test]
    fn wildcard_blocks_supply_defaults_but_are_not_imported() {
        let hosts = parse("Host *\n  User shared\n\nHost db\n  HostName db.internal\n");
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].label, "db");
        assert_eq!(hosts[0].username.as_deref(), Some("shared"));
    }

    #[test]
    fn first_obtained_value_wins() {
        let hosts = parse("Host app\n  User app-user\n\nHost *\n  User fallback\n  Port 2200\n");
        assert_eq!(hosts[0].username.as_deref(), Some("app-user"));
        assert_eq!(hosts[0].port, 2200);
    }

    #[test]
    fn alias_without_hostname_uses_alias_and_percent_h_expands() {
        let hosts = parse("Host bare\n\nHost jump\n  HostName %h.example.net\n");
        assert_eq!(hosts[0].host, "bare");
        assert_eq!(hosts[1].host, "jump.example.net");
    }

    #[test]
    fn equals_syntax_multiple_patterns_and_negation() {
        let hosts = parse(
            "Host a b !a-prod\nHostName=multi.example.com\n\nHost dev-* !dev-secret\n  User dev\n\nHost dev-box\n",
        );
        let a = hosts.iter().find(|h| h.label == "a").unwrap();
        assert_eq!(a.host, "multi.example.com");
        assert!(hosts.iter().any(|h| h.label == "b"));
        let devbox = hosts.iter().find(|h| h.label == "dev-box").unwrap();
        assert_eq!(devbox.username.as_deref(), Some("dev"));
    }

    #[test]
    fn match_blocks_do_not_leak_options() {
        let hosts =
            parse("Match user root\n  Port 666\n\nHost clean\n  HostName clean.example.com\n");
        assert_eq!(hosts[0].port, 22);
    }

    #[test]
    fn options_above_the_first_host_line_apply_to_every_host() {
        let hosts = parse(
            "User shared\nPort 2200\n\nHost web\n  HostName web.example.com\n\nHost db\n  User dba\n",
        );
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].username.as_deref(), Some("shared"));
        assert_eq!(hosts[0].port, 2200);
        // A global value is obtained first, so it beats the host's own block,
        // the same as in OpenSSH.
        assert_eq!(hosts[1].username.as_deref(), Some("shared"));
        assert_eq!(hosts[1].port, 2200);
    }

    #[test]
    fn a_global_identity_file_is_not_a_default_key() {
        let hosts = parse("IdentityFile /keys/work\n\nHost web\n");
        assert_eq!(
            hosts[0].identity_file.as_deref(),
            Some(Path::new("/keys/work"))
        );
        assert!(!hosts[0].is_default_identity);
    }

    #[test]
    fn options_after_a_match_block_stay_out_of_the_global_block() {
        let hosts = parse("User shared\n\nMatch user root\n  Port 666\n\nHost clean\n");
        assert_eq!(hosts[0].username.as_deref(), Some("shared"));
        assert_eq!(hosts[0].port, 22);
    }

    #[test]
    fn options_after_an_include_stay_in_the_block_that_included_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("extra"), "Host inner\n  Port 2222\n").unwrap();
        let hosts = parse_ssh_config("Include extra\nUser shared\n\nHost outer\n", dir.path());

        let inner = hosts.iter().find(|h| h.label == "inner").unwrap();
        assert_eq!(inner.port, 2222);
        assert_eq!(inner.username.as_deref(), Some("shared"));
        let outer = hosts.iter().find(|h| h.label == "outer").unwrap();
        assert_eq!(outer.username.as_deref(), Some("shared"));
        assert_eq!(outer.port, 22);
    }

    #[test]
    fn include_globs_a_folder_part() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["one", "two"] {
            std::fs::create_dir_all(dir.path().join("conf.d").join(name)).unwrap();
            let config = format!("Host {name}\n");
            std::fs::write(dir.path().join("conf.d").join(name).join("config"), config).unwrap();
        }
        let hosts = parse_ssh_config("Include conf.d/*/config\n", dir.path());

        let labels: Vec<&str> = hosts.iter().map(|h| h.label.as_str()).collect();
        assert_eq!(labels, ["one", "two"]);
    }

    #[test]
    fn a_host_without_identity_file_gets_the_default_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("id_rsa"), "rsa").unwrap();
        std::fs::write(dir.path().join("id_ed25519"), "ed25519").unwrap();
        let hosts = parse_ssh_config(
            "Host plain\n\nHost keyed\n  IdentityFile /keys/work\n",
            dir.path(),
        );

        assert_eq!(hosts[0].identity_file, Some(dir.path().join("id_ed25519")));
        assert!(hosts[0].is_default_identity);
        assert_eq!(
            hosts[1].identity_file.as_deref(),
            Some(Path::new("/keys/work"))
        );
        assert!(!hosts[1].is_default_identity);
    }

    #[test]
    fn no_default_key_leaves_the_identity_empty() {
        let dir = tempfile::tempdir().unwrap();
        let hosts = parse_ssh_config("Host plain\n", dir.path());
        assert_eq!(hosts[0].identity_file, None);
        assert!(!hosts[0].is_default_identity);
    }

    #[test]
    fn glob_matching() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("dev-*", "dev-box"));
        assert!(!glob_match("dev-*", "prod-box"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "abbc"));
        assert!(glob_match("*.example.com", "web.example.com"));
    }

    #[test]
    fn termius_export_parses_hosts_keys_groups_tags_snippets() {
        let json = r#"{
            "format": "termius-export",
            "version": 1,
            "groups": [
                {"id": "g1", "name": "infra", "parent_id": null},
                {"id": "g2", "name": "web", "parent_id": "g1"}
            ],
            "tags": [
                {"id": "t1", "name": "vpn"},
                {"id": "t2", "name": " prod "}
            ],
            "keys": [
                {"id": "k1", "name": "id_ed25519", "pem": "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----", "passphrase": null}
            ],
            "snippets": [
                {"id": "s1", "name": " tail syslog ", "script": "tail -f /var/log/syslog"},
                {"id": "s2", "name": "blank", "script": "   "}
            ],
            "hosts": [
                {
                    "label": "web-1", "host": "203.0.113.10", "port": 2222,
                    "username": "deploy", "os": "ubuntu", "group": "g2",
                    "tags": ["t1", "t2"], "startup_snippet": "s1",
                    "auth": {"method": "key", "key_id": "k1", "password": "fallback-pw"}
                },
                {
                    "label": "", "host": "203.0.113.11",
                    "username": "", "os": null, "group": null, "tags": [],
                    "startup_snippet": "s2",
                    "auth": {"method": "password", "key_id": null, "password": "secret"}
                },
                {
                    "label": "bare", "host": "203.0.113.12", "port": 22,
                    "username": "root",
                    "auth": {"method": "none"}
                }
            ]
        }"#;

        let import = parse_termius_export(json).unwrap();
        let hosts = &import.hosts;
        assert_eq!(hosts.len(), 3);

        // The script-less snippet is dropped, so nothing links to it either.
        assert_eq!(import.snippets.len(), 1);
        assert_eq!(import.snippets[0].name, "tail syslog");
        assert_eq!(import.snippets[0].script, "tail -f /var/log/syslog");

        let web1 = &hosts[0];
        assert_eq!(web1.label, "web-1");
        assert_eq!(web1.port, 2222);
        assert_eq!(web1.username.as_deref(), Some("deploy"));
        assert_eq!(web1.os.as_deref(), Some("ubuntu"));
        assert!(web1.key_pem.as_deref().unwrap().contains("PRIVATE KEY"));
        assert_eq!(web1.key_name.as_deref(), Some("id_ed25519"));
        // Password is kept as a fallback even when a key is attached.
        assert_eq!(web1.password.as_deref(), Some("fallback-pw"));
        assert_eq!(
            web1.group_path,
            vec!["infra".to_string(), "web".to_string()]
        );
        assert_eq!(web1.tags, vec!["vpn".to_string(), "prod".to_string()]);
        assert_eq!(web1.startup_snippet.as_deref(), Some("tail syslog"));
        assert_eq!(web1.source, ImportSource::Termius);

        let pw_host = &hosts[1];
        assert_eq!(pw_host.label, "");
        assert_eq!(pw_host.port, 22); // default when unset
        assert_eq!(pw_host.username, None);
        assert!(pw_host.key_pem.is_none());
        assert_eq!(pw_host.password.as_deref(), Some("secret"));
        assert!(pw_host.group_path.is_empty());
        assert_eq!(pw_host.startup_snippet, None);

        let bare = &hosts[2];
        assert!(bare.key_pem.is_none());
        assert!(bare.password.is_none());

        assert_eq!(
            import.skipped,
            vec!["snippet \"blank\" (no name or no script)".to_string()]
        );
    }

    #[test]
    fn port_zero_imports_as_22() {
        assert_eq!(parse("Host a\n  Port 0\n")[0].port, 22);
        assert_eq!(
            jump_of("Host a\n  ProxyJump b\nHost b\n  Port 0\n").port,
            22
        );
        assert_eq!(jump_of("Host a\n  ProxyJump b:0\n").port, 22);
        let json = r#"{"format": "termius-export", "version": 1,
            "hosts": [{"label": "a", "host": "203.0.113.1", "port": 0}]}"#;
        assert_eq!(parse_termius_export(json).unwrap().hosts[0].port, 22);
    }

    #[test]
    fn termius_group_with_a_slash_becomes_nested_folders() {
        let json = r#"{"format": "termius-export", "version": 1,
            "groups": [
                {"id": "g1", "name": "infra / eu/", "parent_id": null},
                {"id": "g2", "name": "web/a", "parent_id": "g1"}
            ],
            "hosts": [{"label": "a", "host": "203.0.113.1", "group": "g2"}]}"#;
        let host = &parse_termius_export(json).unwrap().hosts[0];
        assert_eq!(host.group_path, ["infra", "eu", "web", "a"]);
    }

    #[test]
    fn termius_export_rejects_other_formats() {
        assert!(
            parse_termius_export(r#"{"format": "something-else", "version": 1}"#)
                .unwrap_err()
                .contains("something-else")
        );
    }

    #[test]
    fn termius_export_rejects_other_versions() {
        let error =
            parse_termius_export(r#"{"format": "termius-export", "version": 2}"#).unwrap_err();
        assert_eq!(error, "unsupported termius-export version 2");
    }

    #[test]
    fn a_group_cycle_ends_the_folder_path() {
        let json = r#"{
            "format": "termius-export",
            "version": 1,
            "groups": [
                {"id": "g1", "name": "", "parent_id": "g1"},
                {"id": "g2", "name": "a", "parent_id": "g3"},
                {"id": "g3", "name": "b", "parent_id": "g2"}
            ],
            "hosts": [
                {"label": "nameless", "host": "203.0.113.1", "group": "g1"},
                {"label": "named", "host": "203.0.113.2", "group": "g2"}
            ]
        }"#;

        let import = parse_termius_export(json).unwrap();
        assert!(import.hosts[0].group_path.is_empty());
        assert_eq!(
            import.hosts[1].group_path,
            vec!["b".to_string(), "a".to_string()]
        );
    }

    #[test]
    fn debug_output_hides_passwords_and_keys() {
        let host = ImportedHost {
            key_pem: Some("PEM-BODY".to_string()),
            key_passphrase: Some("key-pass".to_string()),
            password: Some("login-pass".to_string()),
            ..ImportedHost::new(
                "web".into(),
                "203.0.113.1".into(),
                22,
                None,
                ImportSource::Termius,
            )
        };

        let text = format!("{host:?}");
        assert!(
            text.contains("web") && text.contains("<redacted>"),
            "{text}"
        );
        for secret in ["PEM-BODY", "key-pass", "login-pass"] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    #[test]
    fn only_a_bare_tilde_expands_to_the_home_directory() {
        assert_eq!(
            expand_path("~alice/.ssh/id_rsa"),
            PathBuf::from("~alice/.ssh/id_rsa")
        );
        assert_eq!(expand_path("~backup"), PathBuf::from("~backup"));
        assert_eq!(expand_path("%dir/key"), PathBuf::from("%dir/key"));
        assert_eq!(expand_path("/keys/work"), PathBuf::from("/keys/work"));

        let Some(home) = dirs::home_dir() else { return };
        assert_eq!(expand_path("~/.ssh/id_rsa"), home.join(".ssh/id_rsa"));
        assert_eq!(expand_path("%d/.ssh/id_rsa"), home.join(".ssh/id_rsa"));
        assert_eq!(expand_path("~"), home);
    }

    #[test]
    fn termius_export_tells_broken_json_from_a_wrong_shape() {
        for broken in ["not json", r#"{"format": "termius-export", "#, ""] {
            let error = parse_termius_export(broken).unwrap_err();
            assert!(error.starts_with("not valid JSON"), "{error}");
        }

        // Valid JSON, but not this format: never called "not valid JSON".
        for other in [
            r#"{"hosts": []}"#,
            r#"[1, 2, 3]"#,
            r#"{"format": "termius-export", "version": 1, "hosts": {"a": 1}}"#,
        ] {
            let error = parse_termius_export(other).unwrap_err();
            assert!(error.starts_with("not a termius-export file"), "{error}");
        }
    }

    #[test]
    fn termius_export_skips_broken_records_and_keeps_the_rest() {
        let json = r#"{
            "format": "termius-export",
            "version": 1,
            "groups": [{"name": "no id"}, {"id": "g1", "name": "infra"}],
            "keys": [
                {"id": "k1", "name": "good", "pem": "PEM"},
                {"id": "k2", "name": "lost"}
            ],
            "snippets": [{"id": "s1", "name": "ok", "script": "ls"}, "junk"],
            "hosts": [
                {"label": "good", "host": "203.0.113.1", "group": "g1",
                 "auth": {"method": "key", "key_id": "k1"}},
                {"label": "no-address", "auth": {"method": "none"}},
                {"label": "bad-port", "host": "203.0.113.2", "port": "ssh"},
                {"label": "blank", "host": "  "},
                {"label": "lost-key", "host": "203.0.113.3",
                 "auth": {"method": "key", "key_id": "k2"}},
                42
            ]
        }"#;

        let import = parse_termius_export(json).unwrap();

        let labels: Vec<&str> = import.hosts.iter().map(|h| h.label.as_str()).collect();
        assert_eq!(labels, vec!["good", "lost-key"]);
        assert_eq!(import.hosts[0].key_pem.as_deref(), Some("PEM"));
        assert_eq!(import.hosts[0].group_path, vec!["infra".to_string()]);
        // Its key record was skipped, so the host comes in without a key.
        assert!(import.hosts[1].key_pem.is_none());
        assert_eq!(import.snippets.len(), 1);

        let skipped = &import.skipped;
        assert_eq!(skipped.len(), 7, "{skipped:?}");
        assert!(
            skipped[0].starts_with("group \"no id\" (missing field `id`"),
            "{skipped:?}"
        );
        assert!(
            skipped[1].starts_with("key \"lost\" (missing field `pem`"),
            "{skipped:?}"
        );
        assert!(skipped[1].contains("imported without a key"), "{skipped:?}");
        assert!(skipped[2].starts_with("snippet #2 ("), "{skipped:?}");
        assert!(
            skipped[3].starts_with("host \"no-address\" (missing field `host`"),
            "{skipped:?}"
        );
        assert!(skipped[4].starts_with("host \"bad-port\" ("), "{skipped:?}");
        assert!(skipped[5].starts_with("host #6 ("), "{skipped:?}");
        assert_eq!(skipped[6], "host \"blank\" (no address)");
    }

    #[test]
    fn termius_export_reads_a_file_with_a_byte_order_mark_and_null_lists() {
        let json = "\u{feff}{\"format\": \"termius-export\", \"version\": 1, \
                    \"groups\": null, \"tags\": null, \"keys\": null, \"snippets\": null, \
                    \"hosts\": [{\"label\": \"a\", \"host\": \"203.0.113.1\"}]}";

        let import = parse_termius_export(json).unwrap();
        assert_eq!(import.hosts.len(), 1);
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
    }

    #[test]
    fn termius_export_names_snippets_it_cannot_use() {
        let json = r#"{
            "format": "termius-export",
            "version": 1,
            "snippets": [
                {"id": "s1", "name": "ok", "script": "ls"},
                {"id": "s2", "name": "empty", "script": "  "},
                {"id": "s3", "script": "uptime"}
            ]
        }"#;

        let import = parse_termius_export(json).unwrap();
        assert_eq!(import.snippets.len(), 1);
        assert_eq!(
            import.skipped,
            vec![
                "snippet \"empty\" (no name or no script)".to_string(),
                "snippet \"s3\" (no name or no script)".to_string(),
            ]
        );
    }

    #[test]
    fn termius_export_keeps_the_keys_no_host_uses() {
        let json = r#"{
            "format": "termius-export",
            "version": 1,
            "keys": [
                {"id": "used", "name": "used", "pem": "PEM"},
                {"id": "spare", "name": " ", "pem": "PEM-BODY", "passphrase": "key-pass"},
                {"id": "pw", "name": "pw", "pem": "PEM"},
                {"id": "lost", "name": "lost", "pem": "PEM"},
                {"id": "blank", "name": "blank", "pem": "  "}
            ],
            "hosts": [
                {"label": "a", "host": "203.0.113.1",
                 "auth": {"method": "key", "key_id": "used"}},
                {"label": "b", "host": "203.0.113.2",
                 "auth": {"method": "password", "key_id": "pw"}},
                {"label": "c", "host": "", "auth": {"method": "key", "key_id": "lost"}}
            ]
        }"#;

        let keys = parse_termius_export(json).unwrap().unused_keys;
        let names: Vec<&str> = keys.iter().map(|key| key.name.as_str()).collect();
        assert_eq!(names, ["spare", "pw", "lost"]);
        let text = format!("{:?}", keys[0]);
        for secret in ["PEM-BODY", "key-pass"] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    #[test]
    fn termius_host_without_auth_has_no_credentials() {
        let json = r#"{
            "format": "termius-export",
            "version": 1,
            "hosts": [
                {"label": "missing", "host": "203.0.113.1"},
                {"label": "null", "host": "203.0.113.2", "auth": null},
                {"label": "empty", "host": "203.0.113.3", "auth": {}}
            ]
        }"#;

        let import = parse_termius_export(json).unwrap();
        assert!(import.skipped.is_empty(), "{:?}", import.skipped);
        assert_eq!(import.hosts.len(), 3);
        for host in &import.hosts {
            assert!(host.key_pem.is_none());
            assert!(host.password.is_none());
        }
    }

    #[test]
    fn putty_user_with_at_sign() {
        assert_eq!(
            split_putty_user_host("alice@corp.com@srv"),
            Some(("alice@corp.com", "srv"))
        );
        assert_eq!(split_putty_user_host("srv"), None);
    }

    #[test]
    fn putty_percent_decode() {
        assert_eq!(percent_decode("my%20server"), "my server");
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(percent_decode("trail%2"), "trail%2");
        assert_eq!(percent_decode("end%41"), "endA");
        // The two bytes after `%` end inside a two-byte character.
        assert_eq!(percent_decode("50%1\u{e9}"), "50%1\u{e9}");
    }
}
