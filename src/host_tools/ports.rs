//! The TCP ports something listens on, and the local port a forward to one
//! of them gets.

use crate::i18n::tr;
use crate::trf;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use flint_core::remote_command::CommandOutput;

use super::{clean_text, host_message, ToolError};

/// Never with sudo: without root only the names of other users' processes are
/// missing. `/proc` comes before lsof, as busybox has an lsof that takes no
/// options; macOS has no `/proc`, and its netstat refuses these.
pub const LIST_SCRIPT: &str = r#"has() { command -v "$1" >/dev/null 2>&1; }
if has ss && out=$(ss -tlnp 2>/dev/null) && [ -n "$out" ]; then echo @table
elif has netstat && out=$(netstat -tlnp 2>/dev/null) && [ -n "$out" ]; then echo @table
elif [ -r /proc/net/tcp ]; then echo @proc; out=$(cat /proc/net/tcp /proc/net/tcp6 2>/dev/null)
elif has lsof; then echo @lsof; out=$(lsof -nP +c 0 -iTCP -sTCP:LISTEN -Fpcn 2>/dev/null)
else echo "ss, netstat and lsof are missing or do not work here." >&2; exit 1
fi
printf '%s\n' "$out""#;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListenAddress {
    ip: IpAddr,
    /// The interface of a link-local address, which means nothing without it.
    zone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPort {
    pub port: u16,
    addresses: Vec<ListenAddress>,
    /// Empty when the host does not say, as for other users' processes.
    pub processes: Vec<String>,
}

impl OpenPort {
    /// Who can reach it, in a word or two.
    pub fn scope(&self) -> String {
        if self.addresses.iter().any(|a| a.ip.is_unspecified()) {
            return tr("all interfaces").to_string();
        }
        let mut specific = self.addresses.iter().filter(|a| !a.ip.is_loopback());
        let Some(first) = specific.next() else {
            return tr("localhost only").to_string();
        };
        match specific.count() {
            0 => first.ip.to_string(),
            more => trf!("{address} and {more} more", address = first.ip, more = more),
        }
    }

    /// Where a forward connects to on the host: 127.0.0.1 or ::1 when that works,
    /// otherwise an address the program does listen on.
    pub fn target_host(&self) -> String {
        let listens = |ip: IpAddr| self.addresses.iter().any(|a| a.ip == ip);
        let localhost = Ipv4Addr::LOCALHOST;
        if listens(Ipv4Addr::UNSPECIFIED.into()) || listens(localhost.into()) {
            return localhost.to_string();
        }
        // It may take IPv4 as well, but not on every host.
        if listens(Ipv6Addr::UNSPECIFIED.into()) {
            return Ipv6Addr::LOCALHOST.to_string();
        }
        match self.addresses.first() {
            Some(ListenAddress {
                ip,
                zone: Some(zone),
            }) => format!("{ip}%{zone}"),
            Some(ListenAddress { ip, zone: None }) => ip.to_string(),
            None => localhost.to_string(),
        }
    }

    /// Whether a forward to `host` ends here. One to 127.0.0.1 often reaches `[::]` too.
    pub fn is_reached_at(&self, host: &str) -> bool {
        let is_everywhere = self.addresses.iter().any(|a| a.ip.is_unspecified());
        host == self.target_host() || (is_everywhere && host == "127.0.0.1")
    }

    /// What usually listens on this port.
    pub fn usual_service(&self) -> Option<&'static str> {
        Some(match self.port {
            21 => "FTP",
            22 => "SSH",
            25 | 465 | 587 => "SMTP",
            53 => "DNS",
            80 | 8080 => "HTTP",
            110 | 995 => "POP3",
            143 | 993 => "IMAP",
            443 | 8443 => "HTTPS",
            2375 => "Docker API",
            3306 => "MySQL",
            3389 => "RDP",
            5432 => "PostgreSQL",
            6379 => "Redis",
            9200 => "Elasticsearch",
            11211 => "Memcached",
            27017 => "MongoDB",
            _ => return None,
        })
    }

    /// The name of a service that should not face the network but does.
    pub fn exposed_service(&self) -> Option<&'static str> {
        let is_private = matches!(self.port, 2375 | 3306 | 5432 | 6379 | 9200 | 11211 | 27017);
        let is_exposed = is_private && self.addresses.iter().any(|a| is_public(a.ip));
        self.usual_service().filter(|_| is_exposed)
    }

    /// The page behind a forward from `local_port`.
    pub fn local_url(&self, local_port: u16) -> String {
        let scheme = match self.port {
            443 | 8443 => "https",
            _ => "http",
        };
        format!("{scheme}://127.0.0.1:{local_port}")
    }
}

/// Every interface, or an address outside the private ranges.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let is_shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
            !(ip.is_loopback() || ip.is_private() || ip.is_link_local() || is_shared)
        }
        IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            let is_local = first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80;
            !(ip.is_loopback() || is_local)
        }
    }
}

pub fn read_ports(output: &CommandOutput) -> Result<Vec<OpenPort>, ToolError> {
    if !output.is_success() && !output.is_truncated {
        return Err(ToolError::new(
            tr("The open ports could not be read."),
            Some(host_message(output)),
        ));
    }
    let (source, listing) = output.stdout.split_once('\n').unwrap_or_default();
    let sockets = match source.trim() {
        "@table" => listing.lines().filter_map(parse_table_line).collect(),
        "@proc" => listing.lines().filter_map(parse_proc_line).collect(),
        "@lsof" => parse_lsof(listing),
        _ => Vec::new(),
    };
    Ok(merged(sockets))
}

struct Socket {
    address: ListenAddress,
    port: u16,
    processes: Vec<String>,
}

/// A line of `ss` or `netstat`. Their columns differ between versions, but
/// the first word that is an address with a port number is the local one.
fn parse_table_line(line: &str) -> Option<Socket> {
    // ESTAB lines show up when a netstat ignores -l.
    if !line.contains("LISTEN") {
        return None;
    }
    let (address, port) = line.split_whitespace().find_map(parse_address)?;
    let processes = match line.split_once("users:(") {
        Some((_, users)) => ss_processes(users),
        None => netstat_process(line).into_iter().collect(),
    };
    Some(Socket {
        address,
        port,
        processes,
    })
}

/// `("nginx",pid=7,fd=6),("nginx",pid=8,fd=6))`, or `("nginx",7,6)` from an
/// old ss.
fn ss_processes(users: &str) -> Vec<String> {
    let mut names = Vec::new();
    for user in users.split("(\"").skip(1) {
        let name = user
            .split_once("\",pid=")
            .or_else(|| user.split_once("\","))
            .map_or(user, |(name, _)| name);
        add_name(&mut names, name);
    }
    names
}

/// The last column: `812/nginx: master`, or `-` for another user's process.
fn netstat_process(line: &str) -> Option<String> {
    let (_, process) = line.split_once("LISTEN")?;
    let (_, name) = process.trim().split_once('/')?;
    let mut names = Vec::new();
    let title = name.split(':').next().unwrap_or(name);
    // `redis-server *:6379`: the address it listens on is no part of the name.
    add_name(&mut names, title.trim_end_matches(" *"));
    names.pop()
}

fn add_name(names: &mut Vec<String>, name: &str) {
    let name = clean_text(name).trim().to_string();
    if !name.is_empty() && !names.contains(&name) {
        names.push(name);
    }
}

/// `0.0.0.0:80`, `[::]:80`, `:::80`, `*:80` or `127.0.0.53%lo:53`.
fn parse_address(text: &str) -> Option<(ListenAddress, u16)> {
    let (host, port) = text.rsplit_once(':')?;
    let port = port.parse().ok()?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let (host, zone) = match host.split_once('%') {
        Some((host, zone)) => (host, Some(zone)),
        None => (host, None),
    };
    let ip = match host {
        "*" => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        host => host.parse::<IpAddr>().ok()?.to_canonical(),
    };
    let is_link_local = matches!(ip, IpAddr::V6(ip) if ip.segments()[0] & 0xffc0 == 0xfe80);
    let zone = zone.filter(|_| is_link_local).map(clean_text);
    Some((ListenAddress { ip, zone }, port))
}

/// A line of `/proc/net/tcp`, where state `0A` is listening.
fn parse_proc_line(line: &str) -> Option<Socket> {
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.get(3) != Some(&"0A") {
        return None;
    }
    let (address, port) = words.get(1)?.split_once(':')?;
    Some(Socket {
        address: ListenAddress {
            ip: parse_hex_ip(address)?,
            zone: None,
        },
        port: u16::from_str_radix(port, 16).ok()?,
        processes: Vec::new(),
    })
}

/// Words of 32 bits as the host has them in memory.
/// shortcut: assumes a little-endian host, until someone needs s390x without ss.
fn parse_hex_ip(hex: &str) -> Option<IpAddr> {
    if !hex.is_ascii() {
        return None;
    }
    let mut bytes = Vec::with_capacity(16);
    for start in (0..hex.len()).step_by(8) {
        let word = u32::from_str_radix(hex.get(start..start + 8)?, 16).ok()?;
        bytes.extend(word.to_le_bytes());
    }
    if let Ok(v4) = <[u8; 4]>::try_from(bytes.as_slice()) {
        return Some(Ipv4Addr::from(v4).into());
    }
    let v6 = <[u8; 16]>::try_from(bytes.as_slice()).ok()?;
    Some(IpAddr::from(Ipv6Addr::from(v6)).to_canonical())
}

/// `lsof -F` prints one field per line: `c` is the process, then an `n` with
/// the address for each of its sockets.
fn parse_lsof(listing: &str) -> Vec<Socket> {
    let mut sockets = Vec::new();
    let mut process = Vec::new();
    for line in listing.lines() {
        if let Some(name) = line.strip_prefix('c') {
            process.clear();
            add_name(&mut process, &name.replace("\\x20", " "));
        } else if let Some((address, port)) = line.strip_prefix('n').and_then(parse_address) {
            sockets.push(Socket {
                address,
                port,
                processes: process.clone(),
            });
        }
    }
    sockets
}

/// One row per port and program: most listen on IPv4 and IPv6 alike.
fn merged(sockets: Vec<Socket>) -> Vec<OpenPort> {
    let mut ports: Vec<OpenPort> = Vec::new();
    for socket in sockets {
        let twin = ports
            .iter_mut()
            .find(|open| open.port == socket.port && open.processes == socket.processes);
        match twin {
            Some(open) if open.addresses.contains(&socket.address) => {}
            Some(open) => open.addresses.push(socket.address),
            None => ports.push(OpenPort {
                port: socket.port,
                addresses: vec![socket.address],
                processes: socket.processes,
            }),
        }
    }
    ports.sort_by_key(|open| open.port);
    ports
}

/// How many ports to try before giving up.
const LOCAL_PORT_TRIES: u16 = 200;

/// The same number as on the host or the next free one. A port below 1024
/// may need root here, so its next ones start 8000 higher: 80 becomes 8080.
pub fn local_port(wanted: u16, is_free: impl Fn(u16) -> bool) -> Option<u16> {
    if is_free(wanted) {
        return Some(wanted);
    }
    let first = if wanted < 1024 { wanted + 8000 } else { wanted };
    // A port near the end of the range goes on from the start of the free ones.
    let next = |step: u16| first.checked_add(step).unwrap_or(1024 + step);
    (0..LOCAL_PORT_TRIES).map(next).find(|port| is_free(*port))
}

/// Whether a forward can take this port on 127.0.0.1. A program that listens
/// on every interface does not stop the bind, but the forward would hide it.
pub fn is_local_port_free(port: u16) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpListener::bind(address).is_ok()
        && TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(stdout: &str) -> Vec<OpenPort> {
        let output = CommandOutput {
            stdout: stdout.to_string(),
            exit_code: Some(0),
            ..CommandOutput::default()
        };
        read_ports(&output).unwrap()
    }

    /// Port, processes, scope and forward target of every row.
    fn rows(ports: &[OpenPort]) -> Vec<(u16, String, String, String)> {
        ports
            .iter()
            .map(|p| (p.port, p.processes.join("+"), p.scope(), p.target_host()))
            .collect()
    }

    fn row(port: u16, process: &str, scope: &str, target: &str) -> (u16, String, String, String) {
        (port, process.into(), scope.into(), target.into())
    }

    #[test]
    fn ss_output_is_read() {
        let ports = read(
            r#"@table
State  Recv-Q Send-Q                    Local Address:Port  Peer Address:PortProcess
LISTEN 0      511                             0.0.0.0:80         0.0.0.0:*    users:(("nginx",pid=812,fd=6),("nginx",pid=811,fd=6))
LISTEN 0      4096                      127.0.0.53%lo:53         0.0.0.0:*
LISTEN 0      4096                         127.0.0.54:53         0.0.0.0:*
LISTEN 0      200                           127.0.0.1:5432       0.0.0.0:*    users:(("postgres",pid=99,fd=7))
LISTEN 0      200                               [::1]:5432          [::]:*    users:(("postgres",pid=99,fd=6))
LISTEN 0      511                                [::]:80            [::]:*    users:(("nginx",pid=812,fd=7),("nginx",pid=811,fd=7))
LISTEN 0      4096                                  *:9090             *:*    users:(("prometheus",pid=5,fd=3))
LISTEN 0      50                [::ffff:10.0.0.7]:8080             *:*    users:(("java",pid=9,fd=3))
LISTEN 0      128                 [fe80::1%eth0]:546            [::]:*
LISTEN 0      128                               [::1]:631           [::]:*    users:(("cupsd",44,3))
"#,
        );
        assert_eq!(
            rows(&ports),
            [
                row(53, "", "localhost only", "127.0.0.53"),
                row(80, "nginx", "all interfaces", "127.0.0.1"),
                row(546, "", "fe80::1", "fe80::1%eth0"),
                row(631, "cupsd", "localhost only", "::1"),
                row(5432, "postgres", "localhost only", "127.0.0.1"),
                row(8080, "java", "10.0.0.7", "10.0.0.7"),
                row(9090, "prometheus", "all interfaces", "127.0.0.1"),
            ]
        );
    }

    #[test]
    fn netstat_output_is_read() {
        let ports = read(
            "@table
Active Internet connections (only servers)
Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:22              0.0.0.0:*               LISTEN      -
tcp        0      0 127.0.0.1:3000          0.0.0.0:*               LISTEN      1234/node
tcp        0      0 10.0.0.7:22             10.0.0.9:51000          ESTABLISHED 77/sshd: root
tcp6       0      0 :::22                   :::*                    LISTEN      -
tcp6       0      0 :::443                  :::*                    LISTEN      812/nginx: master p
",
        );
        assert_eq!(
            rows(&ports),
            [
                row(22, "", "all interfaces", "127.0.0.1"),
                row(443, "nginx", "all interfaces", "::1"),
                row(3000, "node", "localhost only", "127.0.0.1"),
            ]
        );
        assert!(ports[1].is_reached_at("127.0.0.1") && ports[1].is_reached_at("::1"));
        assert!(!ports[2].is_reached_at("::1"));
        assert_eq!(ports[1].local_url(8443), "https://127.0.0.1:8443");
    }

    #[test]
    fn busybox_netstat_output_is_read() {
        let ports = read(
            "@table
Active Internet connections (only servers)
Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name    
tcp        0      0 0.0.0.0:53              0.0.0.0:*               LISTEN      1802/dnsmasq
tcp        0      0 :::53                   :::*                    LISTEN      1802/dnsmasq
tcp        0      0 ::1:8080                :::*                    LISTEN      1/{main} /bin/sh
tcp        0      0 0.0.0.0:6379            0.0.0.0:*               LISTEN      9/redis-server *:63
",
        );
        assert_eq!(
            rows(&ports),
            [
                row(53, "dnsmasq", "all interfaces", "127.0.0.1"),
                row(6379, "redis-server", "all interfaces", "127.0.0.1"),
                row(8080, "{main} /bin/sh", "localhost only", "::1"),
            ]
        );
    }

    #[test]
    fn lsof_output_is_read() {
        let ports = read(
            "@lsof\np697\ncControlCenter\nf7\nn*:7000\nf8\nn*:7000\np81\ncredis\\x20server\nf6\n\
             n127.0.0.1:6379\nf7\nn[::1]:6379\n",
        );
        assert_eq!(
            rows(&ports),
            [
                row(6379, "redis server", "localhost only", "127.0.0.1"),
                row(7000, "ControlCenter", "all interfaces", "127.0.0.1"),
            ]
        );
    }

    #[test]
    fn proc_net_tcp_is_read() {
        let ports = read(
            "@proc
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0
   1: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0
   2: 0700000A:0016 0900000A:C738 01 00000000:00000000 02:000A7214 00000000     0
  sl  local_address                         remote_address                        st
   0: 00000000000000000000000000000000:0016 00000000000000000000000000000000:0000 0A
   1: 00000000000000000000000001000000:0277 00000000000000000000000000000000:0000 0A
   2: 0000000000000000FFFF00000100007F:1F91 00000000000000000000000000000000:0000 0A
   3: 123:0016 0:0 0A
",
        );
        assert_eq!(
            rows(&ports),
            [
                row(22, "", "all interfaces", "127.0.0.1"),
                row(631, "", "localhost only", "::1"),
                row(8080, "", "localhost only", "127.0.0.1"),
                row(8081, "", "localhost only", "127.0.0.1"),
            ]
        );
    }

    #[test]
    fn a_hostile_process_name_is_only_text() {
        let ports = read(
            "@table\nLISTEN 0 1 0.0.0.0:99 0.0.0.0:* users:((\"\u{1b}[2J$(id)\",\"\",pid=1,fd=3))\n",
        );
        assert_eq!(ports[0].processes, ["[2J$(id)\",\""]);
    }

    #[test]
    fn a_known_port_has_a_usual_service() {
        let service = |port: u16| {
            read(&format!("@table\nLISTEN 0 1 127.0.0.1:{port} 0.0.0.0:*\n"))[0].usual_service()
        };
        assert_eq!(service(22), Some("SSH"));
        assert_eq!(service(6379), Some("Redis"));
        assert_eq!(service(4711), None);
    }

    #[test]
    fn only_exposed_databases_are_marked() {
        let service = |address: &str| {
            let line = format!("@table\nLISTEN 0 1 {address} 0.0.0.0:*\n");
            read(&line)[0].exposed_service()
        };
        assert_eq!(service("0.0.0.0:5432"), Some("PostgreSQL"));
        assert_eq!(service("[::]:2375"), Some("Docker API"));
        assert_eq!(service("203.0.113.9:6379"), Some("Redis"));
        assert_eq!(service("[2001:db8::1]:27017"), Some("MongoDB"));
        for quiet in [
            "127.0.0.1:5432",
            "172.17.0.1:5432",
            "100.101.1.2:3306",
            "[fd00::1]:9200",
            "0.0.0.0:80",
            "0.0.0.0:22",
        ] {
            assert_eq!(service(quiet), None, "{quiet}");
        }
    }

    #[test]
    fn a_failed_listing_keeps_the_reason() {
        let output = CommandOutput {
            stderr: "ss, netstat and lsof are missing\n".to_string(),
            exit_code: Some(1),
            ..CommandOutput::default()
        };
        let error = read_ports(&output).unwrap_err();
        assert_eq!(
            error.detail.as_deref(),
            Some("ss, netstat and lsof are missing")
        );
    }

    #[test]
    fn a_taken_or_low_port_moves_to_the_next_free_one() {
        assert_eq!(local_port(3000, |_| true), Some(3000));
        assert_eq!(local_port(3000, |port| port > 3001), Some(3002));
        assert_eq!(local_port(80, |port| port >= 1024), Some(8080));
        assert_eq!(local_port(443, |port| port > 8443), Some(8444));
        assert_eq!(local_port(65535, |port| port < 65535), Some(1025));
        assert_eq!(local_port(3000, |_| false), None);
    }

    #[test]
    fn a_port_someone_listens_on_is_not_free() {
        for address in ["127.0.0.1:0", "0.0.0.0:0"] {
            let listener = TcpListener::bind(address).unwrap();
            let port = listener.local_addr().unwrap().port();
            assert!(!is_local_port_free(port), "{address}");
            drop(listener);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_script_finds_a_real_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let output = std::process::Command::new("sh")
            .args(["-c", LIST_SCRIPT])
            .output()
            .unwrap();
        let ports = read(&String::from_utf8_lossy(&output.stdout));
        let found = ports.iter().find(|open| open.port == port).unwrap();
        assert_eq!(found.scope(), "localhost only");
    }
}
