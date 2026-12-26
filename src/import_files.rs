//! Hosts from the files of other programs: CSV, MobaXterm, Xshell and SecureCRT. The format is
//! told by what is in a file, not by its name. Passwords in them are never read.
//!
//! The files may come from anywhere, so a value is only ever text here: a key file or a
//! gateway that one names is reported and not opened.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::Path;

use crate::core_errors::tr_error;
use crate::host_tools::clean_text;
use crate::i18n::tr;
use crate::import::{ImportSource, ImportedHost};
use crate::ssh_target::split_hop_address;
use crate::{key, trf, trn};

const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// A session file of Xshell or SecureCRT is a few kilobytes.
const MAX_SESSION_BYTES: u64 = 1024 * 1024;
/// Every row of the import list is drawn.
const MAX_HOSTS: usize = 2000;
const MAX_FOLDER_ENTRIES: usize = 20_000;
const MAX_FOLDER_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FOLDER_DEPTH: usize = 16;
const MAX_LINE_BYTES: usize = 16 * 1024;
const MAX_NAME_CHARS: usize = 255;
/// A record that syncs has to fit in 64 KiB.
const MAX_NOTES_CHARS: usize = 8000;

const NO_PASSWORDS: &str = key!("Saved passwords are not imported.");
const NO_COMMAND: &str = key!("startup command not imported");

#[derive(Default)]
pub struct FileHosts {
    pub hosts: Vec<ImportedHost>,
    /// What was left out, one user-facing line each.
    pub skipped: Vec<String>,
    /// User-facing lines about the file as a whole.
    pub warnings: Vec<String>,
}

impl FileHosts {
    fn add(&mut self, label: &str, host: Result<ImportedHost, String>) {
        match host {
            Ok(host) => self.hosts.push(host),
            Err(reason) => {
                let label = short_text(label, MAX_NAME_CHARS);
                self.skipped.push(trf!(
                    "host \"{label}\" ({reason})",
                    label = label,
                    reason = reason
                ));
            }
        }
    }

    fn warn_once(&mut self, warning: &str) {
        if !self.warnings.iter().any(|known| known == warning) {
            self.warnings.push(warning.to_string());
        }
    }

    fn finish(mut self) -> Self {
        let mut seen = HashSet::new();
        let (mut hosts, mut skipped) = (Vec::new(), std::mem::take(&mut self.skipped));
        for host in self.hosts.drain(..) {
            let place = (host.host.to_lowercase(), host.port, host.username.clone());
            if seen.insert((host.label.clone(), host.group_path.clone(), place)) {
                hosts.push(host);
            } else {
                skipped.push(trf!("host \"{label}\" (listed twice)", label = host.label));
            }
        }
        if hosts.len() > MAX_HOSTS {
            self.warn_once(&trn!(
                hosts.len(),
                "There are {count} hosts. Only the first {limit} are listed.",
                "There are {count} hosts. Only the first {limit} are listed.",
                limit = MAX_HOSTS
            ));
            hosts.truncate(MAX_HOSTS);
        }
        if hosts.iter().any(|host| host.source != ImportSource::Csv) {
            self.warn_once(tr(NO_PASSWORDS));
        }
        Self {
            hosts,
            skipped,
            warnings: self.warnings,
        }
    }
}

/// The text of a file the user picked. The error is user-facing.
pub fn read_text(path: &Path) -> Result<String, String> {
    read_text_up_to(path, MAX_FILE_BYTES)
}

fn read_text_up_to(path: &Path, limit: u64) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(tr_error)?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(tr_error)?;
    if bytes.len() as u64 > limit {
        return Err(trf!("larger than {size} MB", size = limit / 1024 / 1024));
    }
    Ok(decode(&bytes))
}

/// UTF-16 with a byte order mark, UTF-8 with or without one, else Windows-1252.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units = bytes.as_chunks().0.iter().map(|pair| unit(*pair));
        char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(_) => bytes.iter().map(|byte| windows_1252(*byte)).collect(),
        },
    }
}

fn windows_1252(byte: u8) -> char {
    // 0x80 to 0x9f. The five that stand for nothing keep their number.
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// One file with the sessions of another program. The error is user-facing.
pub fn parse_file(path: &Path, text: &str) -> Result<FileHosts, String> {
    let mut found = FileHosts::default();
    if !add_sessions(text, &stem(path), &[], &mut found) {
        found = parse_csv(text)?;
    }
    Ok(found.finish())
}

/// A folder with a file for every session, as Xshell and SecureCRT keep them. Its folders
/// become groups. The error is user-facing.
pub fn read_folder(root: &Path) -> Result<FileHosts, String> {
    let mut walk = FolderWalk {
        found: FileHosts::default(),
        entries_left: MAX_FOLDER_ENTRIES,
        bytes_left: MAX_FOLDER_BYTES,
        is_cut: false,
    };
    walk.read(root, &[]).map_err(tr_error)?;
    if walk.is_cut {
        walk.found
            .warn_once(tr("The folder is too big, so only a part of it was read."));
    }
    Ok(walk.found.finish())
}

struct FolderWalk {
    found: FileHosts,
    entries_left: usize,
    bytes_left: u64,
    is_cut: bool,
}

impl FolderWalk {
    fn read(&mut self, dir: &Path, groups: &[String]) -> std::io::Result<()> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            if self.entries_left == 0 {
                self.is_cut = true;
                break;
            }
            self.entries_left -= 1;
            entries.push(entry?);
        }
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            // The type of the entry itself: a link is neither, so none is followed.
            let kind = entry.file_type()?;
            if kind.is_dir() {
                self.read_inner(&entry.path(), groups);
            } else if kind.is_file() {
                self.read_session(&entry.path(), groups);
            }
        }
        Ok(())
    }

    fn read_inner(&mut self, dir: &Path, groups: &[String]) {
        if groups.len() >= MAX_FOLDER_DEPTH {
            self.is_cut = true;
            return;
        }
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let name = short_text(&name, MAX_NAME_CHARS);
        // The programs' own folders around the sessions are no groups.
        let is_above_sessions = groups
            .iter()
            .all(|group| group.eq_ignore_ascii_case("config"));
        let groups = if is_above_sessions && name.eq_ignore_ascii_case("sessions") {
            Vec::new()
        } else {
            groups.iter().cloned().chain([name.clone()]).collect()
        };
        if let Err(e) = self.read(dir, &groups) {
            self.found.skipped.push(trf!(
                "folder \"{name}\" ({error})",
                name = name,
                error = tr_error(&e)
            ));
        }
    }

    fn read_session(&mut self, path: &Path, groups: &[String]) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.to_ascii_lowercase();
        let is_session = [".xsh", ".ini", ".mxtsessions"]
            .iter()
            .any(|ending| name.ends_with(ending));
        // SecureCRT's settings of a folder, and the ones a new session starts with.
        if !is_session || name == "__folderdata__.ini" || name == "default.ini" {
            return;
        }
        if self.bytes_left == 0 {
            self.is_cut = true;
            return;
        }
        match read_text_up_to(path, MAX_SESSION_BYTES) {
            Ok(text) => {
                self.bytes_left = self.bytes_left.saturating_sub(text.len() as u64);
                add_sessions(&text, &stem(path), groups, &mut self.found);
            }
            Err(e) => {
                let name = short_text(&name, MAX_NAME_CHARS);
                self.found
                    .skipped
                    .push(trf!("file \"{name}\" ({error})", name = name, error = e));
            }
        }
    }
}

fn stem(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

/// `false` when the text is of none of the programs.
fn add_sessions(text: &str, name: &str, groups: &[String], found: &mut FileHosts) -> bool {
    if ini_lines(text).any(|(section, _)| is_bookmarks(section)) {
        add_mobaxterm(text, groups, found);
    } else if ini_value(text, "", "D:\"Is Session\"").is_some()
        || ini_value(text, "", "S:\"Hostname\"").is_some()
    {
        found.add(name, securecrt_host(text, name, groups));
    } else if ini_value(text, "CONNECTION", "Protocol").is_some()
        || ini_value(text, "CONNECTION", "Host").is_some()
    {
        found.add(name, xshell_host(text, name, groups));
    } else {
        return false;
    }
    true
}

/// The lines of an INI file that are not headings, each with the heading it is under.
fn ini_lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut section = "";
    text.lines().filter_map(move |line| {
        let heading = line.trim().strip_prefix('[');
        if let Some(name) = heading.and_then(|heading| heading.strip_suffix(']')) {
            section = name;
            return None;
        }
        Some((section, line))
    })
}

/// `None` when it is empty too.
fn ini_value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    ini_lines(text)
        .filter(|(name, _)| name.eq_ignore_ascii_case(section))
        .filter_map(|(_, line)| line.split_once('='))
        .find(|(name, _)| name.trim() == key)
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
}

/// What every program knows about a session, as the file has it.
struct Session<'a> {
    label: &'a str,
    address: &'a str,
    username: Option<&'a str>,
    /// `None` when it is not a number.
    port: Option<u32>,
    groups: Vec<String>,
}

fn session_host(session: Session, source: ImportSource) -> Result<ImportedHost, String> {
    let address = session.address.trim();
    let address = address.strip_prefix("ssh://").unwrap_or(address);
    if address.is_empty() {
        return Err(tr("no address").to_string());
    }
    let (user, host, _) = split_hop_address(address)
        .filter(|(_, host, _)| is_host(host))
        .ok_or(tr("address not understood"))?;
    let port = session.port.and_then(|port| u16::try_from(port).ok());
    let port = port.filter(|port| *port != 0);
    let label = short_text(session.label, MAX_NAME_CHARS);
    let username = session.username.map(str::to_string).or(user);
    let username = username.map(|user| short_text(&user, MAX_NAME_CHARS));
    let mut imported = ImportedHost::new(
        if label.is_empty() {
            host.clone()
        } else {
            label
        },
        host,
        port.unwrap_or(22),
        username.filter(|user| !user.is_empty()),
        source,
    );
    imported.group_path = session.groups;
    if port.is_none() {
        imported.warnings.push(tr("bad port, now 22").to_string());
    }
    Ok(imported)
}

fn is_host(text: &str) -> bool {
    text.len() <= 255
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || ".-_:%".contains(c))
}

/// Without characters that hide or reorder text.
fn short_text(text: &str, max_chars: usize) -> String {
    let text = clean_text(text);
    text.trim().chars().take(max_chars).collect()
}

fn group_path(text: &str, separators: &[char]) -> Vec<String> {
    text.split(separators)
        .map(|name| short_text(name, MAX_NAME_CHARS))
        .filter(|name| !name.is_empty())
        .take(MAX_FOLDER_DEPTH)
        .collect()
}

/// An SSH session, or why the host is left out.
fn check_protocol(protocol: &str) -> Result<(), String> {
    match protocol.get(..3) {
        Some(start) if start.eq_ignore_ascii_case("ssh") => Ok(()),
        _ => Err(trf!(
            "{protocol}, not SSH",
            protocol = short_text(protocol, 20)
        )),
    }
}

fn key_warning(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    trf!(
        "key {name} not imported",
        name = short_text(name.trim_matches('"'), 60)
    )
}

fn is_bookmarks(section: &str) -> bool {
    section == "Bookmarks" || section.starts_with("Bookmarks_")
}

/// `.mxtsessions` and `MobaXterm.ini`: `[Bookmarks]` and `[Bookmarks_N]` hold a folder each,
/// its path in `SubRep`, and a line per session.
fn add_mobaxterm(text: &str, groups: &[String], found: &mut FileHosts) {
    let users: HashMap<&str, &str> = ini_lines(text)
        .filter(|(section, _)| *section == "Credentials")
        .filter_map(|(_, line)| line.split_once('='))
        // The rest is the password.
        .filter_map(|(name, value)| Some((name.trim(), value.split_once(':')?.0.trim())))
        .collect();
    let mut folder = ("", Vec::new());
    for (section, line) in ini_lines(text) {
        if !is_bookmarks(section) {
            continue;
        }
        if folder.0 != section {
            folder = (section, groups.to_vec());
        }
        if let Some(path) = line.strip_prefix("SubRep=") {
            folder.1.extend(group_path(path, &['\\']));
        } else if let Some((name, fields)) = mobaxterm_session(line) {
            let name = mobaxterm_text(name);
            let host = mobaxterm_host(&name, &fields, folder.1.clone(), &users);
            found.add(&name, host);
        }
    }
}

/// `name=#icon#type%host%port%user%…#font…#start#comment#`. Text for a new connection may
/// stand before the first `#`: `; logout`. The icon is the user's choice and tells nothing.
fn mobaxterm_session(line: &str) -> Option<(&str, Vec<&str>)> {
    // Every `=` in it is tried, so a line without an end would take for ever.
    if line.len() > MAX_LINE_BYTES {
        return None;
    }
    line.match_indices('=').find_map(|(at, _)| {
        let (before, rest) = line[at + 1..].split_once('#')?;
        let before = before.trim();
        let (icon, rest) = rest.split_once('#')?;
        let is_session = before.is_empty() || before.starts_with(';');
        if !is_session || icon.parse::<u32>().is_err() {
            return None;
        }
        let fields = rest.split('#').next()?.split('%').collect();
        Some((line[..at].trim(), fields))
    })
}

fn mobaxterm_host(
    name: &str,
    fields: &[&str],
    groups: Vec<String>,
    users: &HashMap<&str, &str>,
) -> Result<ImportedHost, String> {
    let field = |index: usize| fields.get(index).map_or("", |field| field.trim());
    match field(0) {
        "0" => {}
        "1" => return Err(tr("Telnet, not SSH").to_string()),
        "4" => return Err(tr("RDP, not SSH").to_string()),
        "5" => return Err(tr("VNC, not SSH").to_string()),
        _ => return Err(tr("not SSH").to_string()),
    }
    // `[name]` points at a saved login, whose user name only MobaXterm.ini has.
    let saved_login = field(3)
        .strip_prefix('[')
        .and_then(|name| name.strip_suffix(']'));
    let username = match (saved_login, field(3)) {
        (Some(login), _) => users.get(login).copied(),
        (None, "" | "<default>") => None,
        (None, user) => Some(user),
    };
    let session = Session {
        label: name,
        address: field(1),
        username,
        port: field(2).parse().ok(),
        groups,
    };
    let mut host = session_host(session, ImportSource::MobaXterm)?;
    if let Some(login) = saved_login.filter(|_| username.is_none()) {
        let login = short_text(login, 60);
        host.warnings
            .push(trf!("no user name for {login}", login = login));
    }
    if !field(7).is_empty() {
        host.warnings.push(tr(NO_COMMAND).to_string());
    }
    if !field(8).is_empty() {
        let gateway = short_text(&mobaxterm_text(field(8)), 60);
        host.warnings
            .push(trf!("gateway {gateway} not imported", gateway = gateway));
    }
    if !field(14).is_empty() {
        host.warnings.push(key_warning(&mobaxterm_text(field(14))));
    }
    Ok(host)
}

/// The characters its format needs for itself are written out.
fn mobaxterm_text(text: &str) -> String {
    [
        ("__DIEZE__", "#"),
        ("__PTVIRG__", ";"),
        ("__DBLQUO__", "\""),
        ("__PIPE__", "|"),
        ("__PERCENT__", "%"),
    ]
    .iter()
    .fold(text.to_string(), |text, (code, c)| text.replace(code, c))
}

/// A `.xsh` file, one per session.
fn xshell_host(text: &str, name: &str, groups: &[String]) -> Result<ImportedHost, String> {
    const LOGIN: &str = "CONNECTION:AUTHENTICATION";
    check_protocol(ini_value(text, "CONNECTION", "Protocol").unwrap_or("SSH"))?;
    let session = Session {
        label: name,
        address: ini_value(text, "CONNECTION", "Host").unwrap_or_default(),
        username: ini_value(text, LOGIN, "UserName"),
        port: ini_value(text, "CONNECTION", "Port").map_or(Some(22), |port| port.parse().ok()),
        groups: groups.to_vec(),
    };
    let mut host = session_host(session, ImportSource::Xshell)?;
    if let Some(key) = ini_value(text, LOGIN, "UserKey") {
        host.warnings.push(key_warning(key));
    }
    if let Some(proxy) = ini_value(text, "CONNECTION:PROXY", "Proxy") {
        let proxy = short_text(proxy, 60);
        host.warnings
            .push(trf!("proxy {proxy} not imported", proxy = proxy));
    }
    if ini_value(text, "CONNECTION:SSH", "RemoteCommand").is_some() {
        host.warnings.push(tr(NO_COMMAND).to_string());
    }
    if ini_value(text, "CONNECTION:SSH", "FwdReqCount").is_some_and(|count| count != "0") {
        host.warnings.push(tr("forwards not imported").to_string());
    }
    Ok(host)
}

/// One of SecureCRT's `.ini` files: `S:"name"=text` and `D:"name"=number in hex`.
fn securecrt_host(text: &str, name: &str, groups: &[String]) -> Result<ImportedHost, String> {
    let string = |key: &str| ini_value(text, "", &format!("S:\"{key}\""));
    let protocol = string("Protocol Name").unwrap_or("SSH2");
    check_protocol(protocol)?;
    let port = ini_value(text, "", &format!("D:\"[{protocol}] Port\""));
    let session = Session {
        label: name,
        address: string("Hostname").unwrap_or_default(),
        username: string("Username"),
        port: port.map_or(Some(22), |port| u32::from_str_radix(port, 16).ok()),
        groups: groups.to_vec(),
    };
    let mut host = session_host(session, ImportSource::SecureCrt)?;
    let key = string("Identity Filename V2").or_else(|| string("Identity Filename"));
    // `${VDS_USER_DATA_PATH}\Identity` is the default, there or not.
    if let Some(key) = key.filter(|key| !key.starts_with("${")) {
        host.warnings.push(key_warning(key));
    }
    if let Some(firewall) = string("Firewall Name").filter(|name| *name != "None") {
        let firewall = short_text(firewall, 60);
        host.warnings.push(trf!(
            "firewall {firewall} not imported",
            firewall = firewall
        ));
    }
    Ok(host)
}

/// Which column holds what. The first row names them, in any order.
struct CsvColumns {
    /// In the order they are tried.
    address: Vec<usize>,
    label: Vec<usize>,
    port: Vec<usize>,
    username: Vec<usize>,
    group: Vec<usize>,
    tags: Vec<usize>,
    notes: Vec<usize>,
    protocol: Vec<usize>,
    has_password: bool,
}

impl CsvColumns {
    fn new(header: &[String]) -> Self {
        let names: Vec<String> = header
            .iter()
            .map(|name| name.chars().filter(|c| c.is_alphanumeric()).collect())
            .map(|name: String| name.to_lowercase())
            .collect();
        let find = |known: &[&str]| -> Vec<usize> {
            let columns = known.iter().flat_map(|known| {
                let is_it = move |(at, name): (usize, &String)| (name == known).then_some(at);
                names.iter().enumerate().filter_map(is_it)
            });
            columns.collect()
        };
        Self {
            address: find(&[
                "address",
                "ip",
                "ipaddress",
                "host",
                "hostname",
                "hostip",
                "server",
                "fqdn",
            ]),
            // A host name next to an address is a name for people.
            label: find(&[
                "name",
                "label",
                "title",
                "alias",
                "displayname",
                "sessionname",
                "session",
                "hostname",
                "host",
                "server",
            ]),
            port: find(&["port", "sshport", "portnumber"]),
            username: find(&[
                "user",
                "username",
                "login",
                "loginname",
                "account",
                "sshuser",
            ]),
            group: find(&["group", "groups", "folder", "grouppath", "path", "category"]),
            tags: find(&["tags", "tag", "labels"]),
            notes: find(&[
                "notes",
                "note",
                "description",
                "comment",
                "comments",
                "remark",
            ]),
            protocol: find(&["protocol"]),
            has_password: names
                .iter()
                .any(|name| ["pass", "pwd", "secret"].iter().any(|p| name.contains(p))),
        }
    }
}

fn parse_csv(text: &str) -> Result<FileHosts, String> {
    const UNKNOWN: &str = key!(
        "flint does not know this format. \
         The first line of a CSV file must name its columns, and one of them host or address."
    );
    let first_line = text.lines().find(|line| !line.trim().is_empty());
    let first_line = first_line.unwrap_or_default();
    let count = |separator: &char| first_line.matches(*separator).count();
    // A tie goes to the last one.
    let separator = [';', '\t', ',']
        .into_iter()
        .max_by_key(count)
        .unwrap_or(',');
    let mut rows = csv_rows(text, separator)
        .into_iter()
        .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()));
    let columns = CsvColumns::new(&rows.next().unwrap_or_default());
    if columns.address.is_empty() {
        return Err(tr(UNKNOWN).to_string());
    }
    let mut found = FileHosts::default();
    if columns.has_password {
        found.warn_once(tr("The password column is not imported."));
    }
    for row in rows {
        let label = csv_cell(&row, &columns.label).unwrap_or_default();
        found.add(label, csv_host(&row, label, &columns));
    }
    Ok(found)
}

fn csv_cell<'a>(row: &'a [String], columns: &[usize]) -> Option<&'a str> {
    let cells = columns.iter().filter_map(|column| row.get(*column));
    cells.map(|cell| cell.trim()).find(|cell| !cell.is_empty())
}

fn csv_host(row: &[String], label: &str, columns: &CsvColumns) -> Result<ImportedHost, String> {
    if let Some(protocol) = csv_cell(row, &columns.protocol) {
        check_protocol(protocol)?;
    }
    let address = csv_cell(row, &columns.address).unwrap_or_default();
    // Without a name the row is called after its host, not `root@host:22`.
    let label = if label == address { "" } else { label };
    let port_in_address = split_hop_address(address.trim_start_matches("ssh://"))
        .and_then(|(_, _, port)| port)
        .unwrap_or(22);
    let session = Session {
        label,
        address,
        username: csv_cell(row, &columns.username),
        port: csv_cell(row, &columns.port)
            .map_or(Some(port_in_address.into()), |port| port.parse().ok()),
        groups: group_path(
            csv_cell(row, &columns.group).unwrap_or_default(),
            &['/', '\\'],
        ),
    };
    let mut host = session_host(session, ImportSource::Csv)?;
    for tag in csv_cell(row, &columns.tags)
        .unwrap_or_default()
        .split([',', ';', '|'])
    {
        let tag = short_text(tag.trim().trim_start_matches('#'), MAX_NAME_CHARS);
        if !tag.is_empty() && !host.tags.contains(&tag) {
            host.tags.push(tag);
        }
    }
    host.notes = csv_cell(row, &columns.notes).map(|notes| {
        let is_kept = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
        notes
            .chars()
            .filter(is_kept)
            .take(MAX_NOTES_CHARS)
            .collect()
    });
    Ok(host)
}

/// Rows of cells. A cell in quotes may hold the separator, line breaks and `""` for a quote.
fn csv_rows(text: &str, separator: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut is_quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if is_quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if is_quoted => is_quoted = false,
            // Only at the start: `17" screen` is no quoted cell.
            '"' if cell.trim().is_empty() => {
                cell.clear();
                is_quoted = true;
            }
            _ if is_quoted => cell.push(c),
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            _ if c == separator => row.push(std::mem::take(&mut cell)),
            // A cell is trimmed when it is read.
            _ => cell.push(c),
        }
    }
    row.push(cell);
    rows.push(row);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> FileHosts {
        parse_file(Path::new("web.ini"), text).unwrap()
    }

    /// `group/label user@host:port`.
    fn line(host: &ImportedHost) -> String {
        let path: Vec<&str> = host.group_path.iter().map(String::as_str).collect();
        let path = [path.as_slice(), &[host.label.as_str()]].concat().join("/");
        let user = host.username.as_deref().unwrap_or("-");
        format!("{path} {user}@{}:{}", host.host, host.port)
    }

    fn lines(found: &FileHosts) -> Vec<String> {
        found.hosts.iter().map(line).collect()
    }

    #[test]
    fn text_is_read_in_every_encoding_these_programs_write() {
        let text = "[é€]\r\n";
        let little: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let big: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode(&[&[0xff, 0xfe], little.as_slice()].concat()), text);
        assert_eq!(decode(&[&[0xfe, 0xff], big.as_slice()].concat()), text);
        assert_eq!(decode(&[b"\xef\xbb\xbf", text.as_bytes()].concat()), text);
        assert_eq!(decode(text.as_bytes()), text);
        assert_eq!(decode(b"[\xe9\x80]\r\n"), text);
        assert_eq!(decode(b"\xff\xfea"), "");
        assert_eq!(decode(b""), "");
    }

    #[test]
    fn csv_columns_come_in_any_order_and_cells_in_quotes_hold_anything() {
        let found = parse(
            "Notes,Port,Login,Folder,IP,Name,Tags\r\n\
             \"one, \"\"two\"\"\r\nthree\",2222,deploy,Prod/EU,10.0.0.1,web,\"a; #b,a\"\r\n\
             \r\n\
             ,,,,db.lan,,\r\n",
        );
        assert_eq!(
            lines(&found),
            ["Prod/EU/web deploy@10.0.0.1:2222", "db.lan -@db.lan:22"]
        );
        let web = &found.hosts[0];
        assert_eq!(web.notes.as_deref(), Some("one, \"two\"\nthree"));
        assert_eq!(web.tags, ["a", "b"]);
        assert_eq!(found.hosts[1].notes, None);
        assert!(found.warnings.is_empty() && found.skipped.is_empty());
    }

    #[test]
    fn csv_separators_are_told_from_the_first_line() {
        for text in [
            "name;host;user\nweb;10.0.0.1;a,b\n",
            "name\thost\tuser\nweb\t10.0.0.1\ta,b",
            "\n\"name\",host,user\nweb,10.0.0.1,\"a,b\"\n",
        ] {
            assert_eq!(lines(&parse(text)), ["web a,b@10.0.0.1:22"], "{text:?}");
        }
        assert_eq!(lines(&parse("host\nweb.lan\n")), ["web.lan -@web.lan:22"]);
    }

    #[test]
    fn a_csv_host_name_is_the_label_next_to_an_address() {
        let found = parse("hostname,address\nweb,10.0.0.1\nonly.lan,\n");
        assert_eq!(
            lines(&found),
            ["web -@10.0.0.1:22", "only.lan -@only.lan:22"]
        );
        let found = parse("host,port\nroot@web.lan:2200,\nssh://a@[::1]:23,24\n2001:db8::1,\n");
        assert_eq!(
            lines(&found),
            [
                "web.lan root@web.lan:2200",
                "::1 a@::1:24",
                "2001:db8::1 -@2001:db8::1:22"
            ]
        );
    }

    #[test]
    fn a_password_column_is_only_talked_about() {
        let found = parse("host,Password\nweb,hunter2\n");
        assert_eq!(found.warnings, ["The password column is not imported."]);
        assert_eq!(found.hosts[0].password, None);
        assert!(!format!("{:?}", found.hosts).contains("hunter2"));
    }

    #[test]
    fn csv_rows_that_are_no_ssh_host_are_named() {
        let found = parse(
            "name,host,port,protocol\na,web,0,ssh\nb,web,x,SSH2\nc,web,70000,\nd,web,22,rdp\n\
             e,,22,\nf,two words,22,\ng,-oProxyCommand=x,22,\nh,web,22,ssh\nh,WEB,22,ssh\n",
        );
        assert_eq!(
            lines(&found),
            ["a -@web:22", "b -@web:22", "c -@web:22", "h -@web:22"]
        );
        assert!(found.hosts[..3]
            .iter()
            .all(|h| h.warnings == ["bad port, now 22"]));
        assert_eq!(
            found.skipped,
            [
                "host \"d\" (rdp, not SSH)",
                "host \"e\" (no address)",
                "host \"f\" (address not understood)",
                "host \"g\" (address not understood)",
                "host \"h\" (listed twice)",
            ]
        );
    }

    #[test]
    fn a_file_of_another_kind_is_an_error() {
        for text in [
            "",
            "\n\n",
            "hello",
            "name,user\na,b\n",
            "[section]\nHost=a\n",
        ] {
            let result = parse_file(Path::new("a.txt"), text);
            assert!(result.is_err(), "{text:?}");
        }
    }

    const MOBAXTERM: &str = "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n\
        web=#109#0%10.0.0.1%2222%deploy%%-1%-1%%%%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#MobaFont%10%0#0# #-1\r\n\
        old= ; logout#91#1%10.0.0.2%23%%%2#MobaFont#0# #-1\r\n\
        [Bookmarks_1]\r\nSubRep=Prod\\EU\r\nImgNum=41\r\n\
        a=b=#132#0%db.lan%22%[main]%%-1%-1%top%gate%22%me%0%0%0%C:\\keys\\id.ppk%%#MobaFont#0# #-1\r\n\
        c__DIEZE__1=#109#0%c.lan%22%<default>%%#MobaFont#0# #-1\r\n\
        desk=#91#4%10.0.0.3%3389%admin%#MobaFont#0# #-1\r\n\
        [Bookmarks_2]\r\nSubRep=Lab\r\n\
        web=#109#0%10.0.0.1%22%[gone]%#x#0\r\n\
        [Misc]\r\nweb=#109#0%no.lan%22%x%#x#0\r\n";

    #[test]
    fn mobaxterm_folders_become_groups_and_only_ssh_comes_along() {
        let found = parse(&format!(
            "{MOBAXTERM}[Credentials]\r\nmain=ops:c2VjcmV0\r\n"
        ));
        assert_eq!(
            lines(&found),
            [
                "web deploy@10.0.0.1:2222",
                "Prod/EU/a=b ops@db.lan:22",
                "Prod/EU/c#1 -@c.lan:22",
                "Lab/web -@10.0.0.1:22",
            ]
        );
        assert_eq!(
            found.hosts[1].warnings,
            [
                "startup command not imported",
                "gateway gate not imported",
                "key id.ppk not imported"
            ]
        );
        assert_eq!(found.hosts[3].warnings, ["no user name for gone"]);
        assert_eq!(
            found.skipped,
            [
                "host \"old\" (Telnet, not SSH)",
                "host \"desk\" (RDP, not SSH)"
            ]
        );
        assert_eq!(found.warnings, [NO_PASSWORDS]);
        assert!(!format!("{:?}", found.hosts).contains("c2VjcmV0"));
    }

    const XSHELL: &str = "[SessionInfo]\r\nVersion=7.0\r\n[CONNECTION]\r\nHost=10.0.0.1\r\n\
        Port=2222\r\nProtocol=SSH\r\n[CONNECTION:PROXY]\r\nProxy=corp\r\n[CONNECTION:SSH]\r\n\
        FwdReqCount=1\r\nRemoteCommand=\r\n[CONNECTION:AUTHENTICATION]\r\nUserName=deploy\r\n\
        Password=c2VjcmV0\r\nUserKey=work\r\n";

    #[test]
    fn an_xshell_session_is_read() {
        let found = parse(XSHELL);
        assert_eq!(lines(&found), ["web deploy@10.0.0.1:2222"]);
        assert_eq!(
            found.hosts[0].warnings,
            [
                "key work not imported",
                "proxy corp not imported",
                "forwards not imported"
            ]
        );
        assert!(!format!("{:?}", found.hosts).contains("c2VjcmV0"));
        let telnet = parse(&XSHELL.replace("=SSH", "=TELNET"));
        assert_eq!(telnet.skipped, ["host \"web\" (TELNET, not SSH)"]);
    }

    const SECURECRT: &str = "D:\"Is Session\"=00000001\r\nS:\"Protocol Name\"=SSH2\r\n\
        S:\"Username\"=deploy\r\nS:\"Password V2\"=02:c2VjcmV0\r\nD:\"[SSH1] Port\"=00000016\r\n\
        D:\"[SSH2] Port\"=000008ae\r\nS:\"Hostname\"=10.0.0.1\r\nS:\"Firewall Name\"=None\r\n\
        S:\"Identity Filename V2\"=C:\\keys\\id::rawkey\r\n";

    #[test]
    fn a_securecrt_session_is_read_with_its_port_in_hex() {
        let found = parse(SECURECRT);
        assert_eq!(lines(&found), ["web deploy@10.0.0.1:2222"]);
        assert_eq!(found.hosts[0].warnings, ["key id::rawkey not imported"]);
        assert!(!format!("{:?}", found.hosts).contains("c2VjcmV0"));
        let old = parse(&SECURECRT.replace("=SSH2", "=SSH1"));
        assert_eq!(old.hosts[0].port, 22);
        let bad = parse(&SECURECRT.replace("000008ae", "0001ffff"));
        assert_eq!(bad.hosts[0].warnings[0], "bad port, now 22");
        let rdp = parse(&SECURECRT.replace("=SSH2", "=RDP"));
        assert_eq!(rdp.skipped, ["host \"web\" (RDP, not SSH)"]);
    }

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn folders_of_sessions_become_groups() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Sessions/web.xsh", XSHELL);
        write(root, "Sessions/Prod/EU/web.XSH", XSHELL);
        write(root, "Sessions/Prod/crt.ini", SECURECRT);
        write(root, "Sessions/Prod/Default.ini", SECURECRT);
        write(root, "Sessions/Prod/__FolderData__.ini", SECURECRT);
        write(root, "Sessions/Prod/notes.txt", SECURECRT);
        write(root, "Sessions/other.ini", "[a]\nb=c\n");
        let expected = [
            "Prod/EU/web deploy@10.0.0.1:2222",
            "Prod/crt deploy@10.0.0.1:2222",
            "web deploy@10.0.0.1:2222",
        ];
        assert_eq!(lines(&read_folder(root).unwrap()), expected);
        let found = read_folder(&root.join("Sessions")).unwrap();
        assert_eq!(lines(&found), expected);
        assert!(found.skipped.is_empty());
        assert!(read_folder(&root.join("missing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_in_a_folder_are_not_followed() {
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.xsh", XSHELL);
        let dir = tempfile::tempdir().unwrap();
        let link = |to: &Path, name: &str| {
            std::os::unix::fs::symlink(to, dir.path().join(name)).unwrap();
        };
        link(outside.path(), "folder");
        link(&outside.path().join("secret.xsh"), "file.xsh");
        link(dir.path(), "loop");
        assert!(read_folder(dir.path()).unwrap().hosts.is_empty());
    }

    #[test]
    fn a_folder_has_limits() {
        let dir = tempfile::tempdir().unwrap();
        let deep = "d/".repeat(MAX_FOLDER_DEPTH + 1);
        write(dir.path(), &format!("{deep}web.xsh"), XSHELL);
        let big = " ".repeat(MAX_SESSION_BYTES as usize + 1);
        write(dir.path(), "big.ini", &big);
        let found = read_folder(dir.path()).unwrap();
        assert!(found.hosts.is_empty());
        assert_eq!(found.skipped, ["file \"big.ini\" (larger than 1 MB)"]);
        assert_eq!(found.warnings.len(), 1);

        let mut many = String::from("host\n");
        for n in 0..=MAX_HOSTS {
            many.push_str(&format!("h{n}\n"));
        }
        let found = parse(&many);
        assert_eq!(found.hosts.len(), MAX_HOSTS);
        assert_eq!(
            found.warnings,
            ["There are 2001 hosts. Only the first 2000 are listed."]
        );
    }

    #[test]
    fn names_are_cleaned_and_cut() {
        let long = "é".repeat(1000);
        let found = parse(&format!(
            "name,host,notes\n\"a\u{202e}\u{7}b\",web,{long}\n{long},db,\n"
        ));
        assert_eq!(found.hosts[0].label, "ab");
        assert_eq!(found.hosts[1].label.chars().count(), MAX_NAME_CHARS);
        let deep = "x/".repeat(100);
        let found = parse(&format!("host,group\nweb,{deep}\n"));
        assert_eq!(found.hosts[0].group_path.len(), MAX_FOLDER_DEPTH);
    }

    #[test]
    fn a_file_with_anything_in_it_does_not_panic() {
        let csv = "name,host,port,user,group\n\"é\"\"\",a@[::1]:2,x,é,/\\\n\"";
        for text in [csv, MOBAXTERM, XSHELL, SECURECRT] {
            for end in (0..=text.len()).filter(|end| text.is_char_boundary(*end)) {
                let _ = parse_file(Path::new(""), &text[..end]);
                let _ = parse_file(Path::new(".."), &text[end..]);
                // The same with something odd in the middle.
                let odd = format!("{}é%#\"=[]\0{}", &text[..end], &text[end..]);
                let _ = parse_file(Path::new("é"), &odd);
            }
        }
        for byte in 0..=u8::MAX {
            decode(&[byte, 0xfe, byte]);
        }
    }
}
