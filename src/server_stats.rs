//! What the server panel reads from a host: a short script run over an exec
//! channel, and the parsing of what it prints. The numbers come from `/proc`,
//! so the live part needs a Linux server.

use crate::key;
use std::collections::HashMap;
use std::time::Duration;

use base64::Engine as _;

/// Printed once per panel: what the machine is.
pub const INFO_SCRIPT: &str = r#"export LC_ALL=C
echo @host; hostname 2>/dev/null || cat /proc/sys/kernel/hostname
echo @os; (. /etc/os-release && echo "$PRETTY_NAME") 2>/dev/null
echo @kernel; uname -sr
echo @arch; uname -m
echo @cpu; grep -m 1 'model name' /proc/cpuinfo 2>/dev/null
echo @cores; getconf _NPROCESSORS_ONLN 2>/dev/null
echo @ip; ip -o addr show scope global 2>/dev/null || hostname -I 2>/dev/null
"#;

/// Printed on every tick. Its section names differ from those above, so both
/// scripts can run as one.
pub const SAMPLE_SCRIPT: &str = r#"export LC_ALL=C
echo @stat; cat /proc/stat
echo @mem; cat /proc/meminfo
echo @load; cat /proc/loadavg
echo @uptime; cat /proc/uptime
echo @net; cat /proc/net/dev
echo @df; if df -kPl / >/dev/null 2>&1; then df -kPl; else df -kP; fi # busybox df has no -l
"#;

/// The scripts go as base64, so that the login shell (fish, csh) never
/// parses them: only `sh` does. Older macOS decodes with `-D`, not `-d`.
pub(crate) fn command_for(script: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(script);
    format!("echo {encoded} | sh -c \"base64 -d 2>/dev/null || base64 -D\" | sh 2>/dev/null")
}

/// The output split at its `@name` lines.
fn sections(output: &str) -> HashMap<&str, Vec<&str>> {
    let mut sections: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut current = "";
    for line in output.lines() {
        if let Some(name) = line.strip_prefix('@') {
            current = name.trim();
            sections.entry(current).or_default();
            continue;
        }
        if !current.is_empty() {
            sections.entry(current).or_default().push(line);
        }
    }
    sections
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemInfo {
    pub hostname: String,
    pub os_name: Option<String>,
    pub kernel: String,
    pub arch: String,
    pub cpu_model: Option<String>,
    pub cpu_count: Option<usize>,
    /// Label and address, IPv4 first.
    pub addresses: Vec<(&'static str, String)>,
}

pub fn parse_info(output: &str) -> SystemInfo {
    let sections = sections(output);
    let first = |name: &str| -> Option<String> {
        sections
            .get(name)?
            .iter()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
            .map(str::to_string)
    };
    let cpu_model = first("cpu")
        .and_then(|line| {
            line.split_once(':')
                .map(|(_, model)| model.trim().to_string())
        })
        .filter(|model| !model.is_empty());
    let addresses = sections
        .get("ip")
        .map(|lines| parse_addresses(lines))
        .unwrap_or_default();
    SystemInfo {
        hostname: first("host").unwrap_or_default(),
        os_name: first("os"),
        kernel: first("kernel").unwrap_or_default(),
        arch: first("arch").unwrap_or_default(),
        cpu_model,
        cpu_count: first("cores").and_then(|count| count.parse().ok()),
        addresses,
    }
}

/// `hostname -I` prints the addresses on one line; `ip -o addr` prints one
/// interface per line ("2: eth0    inet 10.0.0.5/24 ...").
fn parse_addresses(lines: &[&str]) -> Vec<(&'static str, String)> {
    let mut addresses: Vec<(&'static str, String)> = Vec::new();
    for line in lines {
        let words: Vec<&str> = line.split_whitespace().collect();
        let is_ip_output = words.iter().any(|word| *word == "inet" || *word == "inet6");
        if !is_ip_output {
            addresses.extend(
                words
                    .iter()
                    .map(|ip| (address_label("", ip), ip.to_string())),
            );
            continue;
        }
        let interface = words
            .get(1)
            .and_then(|name| name.split('@').next())
            .unwrap_or("");
        for pair in words.windows(2) {
            if pair[0] == "inet" || pair[0] == "inet6" {
                let ip = pair[1].split('/').next().unwrap_or(pair[1]);
                addresses.push((address_label(interface, ip), ip.to_string()));
            }
        }
    }
    addresses.sort_by_key(|(_, ip)| ip.contains(':'));
    addresses.dedup_by(|a, b| a.1 == b.1);
    addresses
}

/// What an address is for: by interface name when `ip` gave one, else by range.
/// Docker names its bridges `br-` and the network id's first 12 hex digits.
/// Routers have `br-lan` too, which is not Docker.
fn is_docker_bridge(interface: &str) -> bool {
    interface
        .strip_prefix("br-")
        .is_some_and(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn address_label(interface: &str, ip: &str) -> &'static str {
    use std::net::IpAddr;
    const BY_INTERFACE: &[(&str, &str)] = &[
        ("docker0", "Docker"),
        ("tailscale", "Tailscale"),
        ("wg", "WireGuard"),
        ("virbr", "libvirt"),
        ("cni", "Kubernetes"),
        ("flannel", "Kubernetes"),
        ("cali", "Kubernetes"),
    ];
    if let Some((_, label)) = BY_INTERFACE
        .iter()
        .find(|(prefix, _)| interface.starts_with(prefix))
    {
        return label;
    }
    if is_docker_bridge(interface) {
        return "Docker";
    }
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) if v4.is_loopback() => "Loopback",
        Ok(IpAddr::V4(v4)) if v4.is_private() => key!("Private IPv4"),
        Ok(IpAddr::V4(v4)) if v4.is_link_local() => "Link-local",
        // 100.64.0.0/10, also what Tailscale hands out
        Ok(IpAddr::V4(v4)) if v4.octets()[0] == 100 && v4.octets()[1] & 0xC0 == 64 => "CGNAT",
        Ok(IpAddr::V4(_)) => key!("Public IPv4"),
        Ok(IpAddr::V6(v6)) if v6.is_loopback() => "Loopback",
        Ok(IpAddr::V6(v6)) if v6.is_unicast_link_local() => "Link-local",
        Ok(IpAddr::V6(v6)) if v6.is_unique_local() => key!("Private IPv6"),
        Ok(IpAddr::V6(_)) => key!("Public IPv6"),
        Err(_) => key!("Address"),
    }
}

/// Jiffies summed over every CPU since boot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CpuTimes {
    pub total: u64,
    pub idle: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

impl Memory {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    pub fn swap_used(&self) -> u64 {
        self.swap_total.saturating_sub(self.swap_free)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    pub mount: String,
    pub size: u64,
    pub used: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub cpu: CpuTimes,
    pub cpu_count: usize,
    pub memory: Memory,
    pub load: [f32; 3],
    pub uptime: Duration,
    /// Bytes received and sent since boot, all interfaces but loopback.
    pub net_rx: u64,
    pub net_tx: u64,
    pub disks: Vec<Disk>,
}

/// `None` when the host has no `/proc/stat`: not Linux.
pub fn parse_sample(output: &str) -> Option<Sample> {
    let sections = sections(output);
    let stat = sections.get("stat")?;
    let cpu = stat.iter().find_map(|line| parse_cpu_line(line))?;
    let cpu_count = stat
        .iter()
        .filter(|line| {
            line.strip_prefix("cpu")
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
        .count();
    let lines = |name: &str| sections.get(name).map(Vec::as_slice).unwrap_or_default();
    let (net_rx, net_tx) = parse_net(lines("net"));
    Some(Sample {
        cpu,
        cpu_count: cpu_count.max(1),
        memory: parse_memory(lines("mem")),
        load: parse_load(lines("load")),
        uptime: parse_uptime(lines("uptime")),
        net_rx,
        net_tx,
        disks: parse_disks(lines("df")),
    })
}

/// "cpu  user nice system idle iowait irq softirq steal guest guest_nice".
/// Guest time is already counted in user, so it is left out.
fn parse_cpu_line(line: &str) -> Option<CpuTimes> {
    let rest = line.strip_prefix("cpu ")?;
    let fields: Vec<u64> = rest
        .split_whitespace()
        .take(8)
        .map(|field| field.parse().unwrap_or(0))
        .collect();
    if fields.len() < 4 {
        return None;
    }
    let idle = fields[3] + fields.get(4).copied().unwrap_or(0);
    Some(CpuTimes {
        total: fields.iter().sum(),
        idle,
    })
}

/// Values are in kB.
fn parse_memory(lines: &[&str]) -> Memory {
    let mut values: HashMap<&str, u64> = HashMap::new();
    for line in lines {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse().ok()) else {
            continue;
        };
        values.insert(key.trim(), kb);
    }
    let kb = |key: &str| values.get(key).copied().unwrap_or(0);
    // Kernels before 3.14 have no MemAvailable.
    let available = values
        .get("MemAvailable")
        .copied()
        .unwrap_or_else(|| kb("MemFree") + kb("Buffers") + kb("Cached"));
    Memory {
        total: kb("MemTotal") * 1024,
        available: available * 1024,
        swap_total: kb("SwapTotal") * 1024,
        swap_free: kb("SwapFree") * 1024,
    }
}

fn parse_load(lines: &[&str]) -> [f32; 3] {
    let mut load = [0.0; 3];
    let Some(line) = lines.first() else {
        return load;
    };
    for (slot, value) in load.iter_mut().zip(line.split_whitespace()) {
        *slot = value.parse().unwrap_or(0.0);
    }
    load
}

fn parse_uptime(lines: &[&str]) -> Duration {
    lines
        .first()
        .and_then(|line| line.split_whitespace().next())
        .and_then(|seconds| seconds.parse::<f64>().ok())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .unwrap_or_default()
}

/// Interfaces whose traffic the server's own network cards carry and count too: bridges,
/// containers, virtual machines, tunnels, bonds and VLANs. A bond is left out and not its
/// members, as only the bond is known by name.
fn repeats_an_uplink(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "docker",
        "podman",
        "veth",
        "br-",
        "virbr",
        "vmbr",
        "lxdbr",
        "fwbr",
        "fwln",
        "fwpr",
        "cni",
        "flannel",
        "cali",
        "cilium",
        "lxc",
        "vnet",
        "tap",
        "tun",
        "wg",
        "tailscale",
        "bond",
        "team",
        "vlan",
        "ifb",
        "dummy",
    ];
    let is_numbered_bridge = name
        .strip_prefix("br")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    // eth0.100 is VLAN 100 on eth0.
    is_numbered_bridge || name.contains('.') || PREFIXES.iter().any(|p| name.starts_with(p))
}

/// "  eth0: rx_bytes rx_packets ... (8 fields) tx_bytes ...". Old kernels
/// glue a large first number to the colon, so the line is cut there first.
fn parse_net(lines: &[&str]) -> (u64, u64) {
    let interfaces: Vec<(&str, u64, u64)> = lines
        .iter()
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let fields: Vec<u64> = rest
                .split_whitespace()
                .map(|field| field.parse().unwrap_or(0))
                .collect();
            Some((name.trim(), *fields.first()?, *fields.get(8)?))
        })
        .filter(|(name, ..)| *name != "lo")
        .collect();
    let has_uplink = interfaces.iter().any(|(name, ..)| !repeats_an_uplink(name));
    interfaces
        .iter()
        // Inside a container a tunnel or a VLAN may be all there is.
        .filter(|(name, ..)| !has_uplink || !repeats_an_uplink(name))
        .fold((0, 0), |(rx, tx), (_, r, t)| (rx + r, tx + t))
}

/// `df -kP`: "Filesystem 1024-blocks Used Available Capacity Mounted on".
/// Keeps the root and real block devices, once each: a bind mount repeats
/// its device, and loop devices are snap packages.
fn parse_disks(lines: &[&str]) -> Vec<Disk> {
    let mut disks: Vec<Disk> = Vec::new();
    let mut seen_devices: Vec<&str> = Vec::new();
    let mut overlay = None;
    for line in lines.iter().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.len() < 6 {
            continue;
        }
        let device = words[0];
        let mount = words[5..].join(" ");
        // Containers bind single files there, such as /etc/hosts.
        if mount.starts_with("/etc/") {
            continue;
        }
        let is_block_device = device.starts_with("/dev/") && !device.starts_with("/dev/loop");
        if mount != "/" && !is_block_device {
            continue;
        }
        if seen_devices.contains(&device) {
            continue;
        }
        let (Ok(size), Ok(used)) = (words[1].parse::<u64>(), words[2].parse::<u64>()) else {
            continue;
        };
        let disk = Disk {
            mount,
            size: size * 1024,
            used: used * 1024,
        };
        // The disk the overlay lies on, seen through a folder bound into the container.
        let is_overlay_disk = overlay
            .as_ref()
            .is_some_and(|root: &Disk| (root.size, root.used) == (disk.size, disk.used));
        if is_overlay_disk {
            continue;
        }
        if device == "overlay" {
            overlay = Some(disk.clone());
        }
        seen_devices.push(device);
        disks.push(disk);
    }
    disks
}

/// Busy share of all CPUs between two samples, 0 to 100.
pub fn cpu_percent(previous: &CpuTimes, current: &CpuTimes) -> f32 {
    let total = current.total.saturating_sub(previous.total);
    if total == 0 {
        return 0.0;
    }
    let idle = current.idle.saturating_sub(previous.idle);
    (total.saturating_sub(idle) as f32 / total as f32 * 100.0).clamp(0.0, 100.0)
}

pub fn bytes_per_second(previous: u64, current: u64, elapsed: Duration) -> f64 {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return 0.0;
    }
    current.saturating_sub(previous) as f64 / seconds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_ignores_values_a_duration_cannot_hold() {
        for line in ["-1 0", "NaN 0", "inf 0", "1e30 0"] {
            assert_eq!(parse_uptime(&[line]), Duration::ZERO);
        }
        assert_eq!(parse_uptime(&["12.5 3"]), Duration::from_millis(12_500));
    }

    const SAMPLE: &str = "@stat
cpu  4705 356 584 3699 23 23 0 0 0 0
cpu0 1393280 32966 572056 13343292 6130 0 17875 0 23933 0
cpu1 1335532 31914 576893 13352853 5779 0 1376 0 23458 0
intr 114930548 113199788 3 0 5 263 0 4 [... lots more numbers ...]
@mem
MemTotal:        8040624 kB
MemFree:          256084 kB
MemAvailable:    5120312 kB
Buffers:          102400 kB
Cached:          4000000 kB
SwapTotal:       2097148 kB
SwapFree:        1048574 kB
@load
0.52 0.38 0.30 2/412 31337
@uptime
350735.47 234388.90
@net
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo:  123456     100    0    0    0     0          0         0   123456     100    0    0    0     0       0          0
  eth0: 1000000    2000    0    0    0     0          0         0   500000    1500    0    0    0     0       0          0
 wlan0:2000000     10    0    0    0     0          0         0     4000      20    0    0    0     0       0          0
@df
Filesystem     1024-blocks      Used Available Capacity Mounted on
udev               4000000         0   4000000       0% /dev
tmpfs               804064      1764    802300       1% /run
/dev/sda1         98000000  41000000  52000000      45% /
/dev/loop0           65536     65536         0     100% /snap/core20/2105
/dev/sdb1        500000000 100000000 400000000      20% /mnt/data disk
/dev/sda1         98000000  41000000  52000000      45% /var/lib/docker/bind
";

    #[test]
    fn a_linux_sample_is_read_whole() {
        let sample = parse_sample(SAMPLE).unwrap();
        assert_eq!(
            sample.cpu,
            CpuTimes {
                total: 9390,
                idle: 3722
            }
        );
        assert_eq!(sample.cpu_count, 2);
        assert_eq!(sample.memory.total, 8040624 * 1024);
        assert_eq!(sample.memory.used(), (8040624 - 5120312) * 1024);
        assert_eq!(sample.memory.swap_used(), (2097148 - 1048574) * 1024);
        assert_eq!(sample.load, [0.52, 0.38, 0.30]);
        assert_eq!(sample.uptime.as_secs(), 350735);
        assert_eq!((sample.net_rx, sample.net_tx), (3_000_000, 504_000));
    }

    #[test]
    fn traffic_is_counted_once_on_the_network_cards() {
        let net = |names: &[&str]| {
            let lines: Vec<String> = names
                .iter()
                .enumerate()
                .map(|(ix, name)| {
                    let rx = 1u64 << ix;
                    format!("{name}: {rx} 1 0 0 0 0 0 0 {} 1 0 0 0 0 0 0", rx * 1000)
                })
                .collect();
            parse_net(&lines.iter().map(String::as_str).collect::<Vec<_>>())
        };
        let docker_host = [
            "    lo",
            "  eth0",
            "docker0",
            "br-1a2b3c4d5e6f",
            "veth12ab@if3",
            "virbr0",
            "cni0",
            "flannel.1",
            "cali123",
            "lxcbr0",
            "vnet0",
            "tap0",
            "wg0",
            "tun0",
            "tailscale0",
        ];
        assert_eq!(net(&docker_host), (2, 2000));
        // Every card counts, a bond over two of them and its VLAN do not.
        assert_eq!(net(&["eno1", "eno2", "bond0", "bond0.20"]), (3, 3000));
        assert_eq!(
            net(&["ens18", "ens18.100", "vlan5", "vmbr0", "br0"]),
            (1, 1000)
        );
        assert_eq!(net(&["enp3s0", "wlan0", "brcm0"]), (7, 7000));
        // Nothing but tunnels: count them, still without the loopback.
        assert_eq!(net(&["lo", "wg0", "eth0.5"]), (6, 6000));
        assert_eq!(net(&["lo"]), (0, 0));
        assert_eq!(parse_net(&["eth0: 1 2 3", "Inter-| Receive"]), (0, 0));
    }

    #[test]
    fn disks_keep_the_root_and_real_devices_once() {
        let sample = parse_sample(SAMPLE).unwrap();
        let mounts: Vec<&str> = sample.disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/mnt/data disk"]);
        assert_eq!(sample.disks[0].used, 41_000_000 * 1024);
    }

    #[test]
    fn a_container_root_on_overlay_still_shows() {
        let df = [
            "Filesystem 1024-blocks Used Available Capacity Mounted on",
            "overlay 1000 500 500 50% /",
        ];
        assert_eq!(parse_disks(&df).len(), 1);
    }

    #[test]
    fn a_container_shows_its_root_and_other_disks_only() {
        let df = [
            "Filesystem 1024-blocks Used Available Capacity Mounted on",
            "overlay 1000 500 500 50% /",
            "/dev/vda1 1000 500 500 50% /etc/resolv.conf",
            "/dev/vda1 1000 500 500 50% /app/config.yml",
            "/dev/vdb1 3000 100 2900 4% /etc/hosts",
            "/dev/vdc1 1000 10 990 1% /data",
        ];
        let disks = parse_disks(&df);
        let mounts: Vec<&str> = disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/data"]);
    }

    #[test]
    fn a_host_without_proc_has_no_sample() {
        assert_eq!(parse_sample("@stat\n@mem\n@load\n"), None);
    }

    #[test]
    fn old_kernels_without_mem_available_add_up_free_memory() {
        let memory = parse_memory(&[
            "MemTotal: 1000 kB",
            "MemFree: 100 kB",
            "Buffers: 50 kB",
            "Cached: 250 kB",
        ]);
        assert_eq!(memory.available, 400 * 1024);
    }

    #[test]
    fn cpu_percent_is_the_busy_share_between_samples() {
        let before = CpuTimes {
            total: 1000,
            idle: 800,
        };
        let after = CpuTimes {
            total: 1200,
            idle: 950,
        };
        assert_eq!(cpu_percent(&before, &after), 25.0);
        assert_eq!(cpu_percent(&after, &after), 0.0);
    }

    #[test]
    fn info_reads_every_field_and_puts_ipv4_first() {
        let info = parse_info(
            "@host\nweb-01\n@os\nUbuntu 24.04.1 LTS\n@kernel\nLinux 6.8.0-45-generic\n\
             @arch\nx86_64\n@cpu\nmodel name\t: AMD EPYC 7763 64-Core Processor\n\
             @cores\n4\n@ip\n2a01:4f8::1 10.0.0.5 \n",
        );
        assert_eq!(info.hostname, "web-01");
        assert_eq!(info.os_name.as_deref(), Some("Ubuntu 24.04.1 LTS"));
        assert_eq!(
            info.cpu_model.as_deref(),
            Some("AMD EPYC 7763 64-Core Processor")
        );
        assert_eq!(info.cpu_count, Some(4));
        assert_eq!(
            info.addresses,
            [
                ("Private IPv4", "10.0.0.5".to_string()),
                ("Public IPv6", "2a01:4f8::1".to_string())
            ]
        );
    }

    #[test]
    fn ip_addr_output_gives_the_addresses_without_prefix() {
        let addresses = parse_addresses(&[
            "2: eth0    inet 10.0.0.5/24 brd 10.0.0.255 scope global eth0",
            "2: eth0    inet6 2a01:4f8::1/64 scope global",
        ]);
        assert_eq!(
            addresses,
            [
                ("Private IPv4", "10.0.0.5".to_string()),
                ("Public IPv6", "2a01:4f8::1".to_string())
            ]
        );
    }

    #[test]
    fn addresses_are_labelled_by_interface_then_by_range() {
        let addresses = parse_addresses(&[
            "2: eth0    inet 159.173.136.196/24 brd 159.173.136.255 scope global eth0",
            "3: docker0    inet 172.17.0.1/16 brd 172.17.255.255 scope global docker0",
            "4: br-1a2b3c4d5e6f    inet 172.18.0.1/16 scope global br-1a2b3c4d5e6f",
            "5: tailscale0    inet 100.101.1.2/32 scope global tailscale0",
            "6: wg0    inet 10.8.0.1/24 scope global wg0",
        ]);
        let labels: Vec<&str> = addresses.iter().map(|(label, _)| *label).collect();
        assert_eq!(
            labels,
            ["Public IPv4", "Docker", "Docker", "Tailscale", "WireGuard"]
        );
        // hostname -I has no interface names: the range decides
        assert_eq!(address_label("", "172.17.0.1"), "Private IPv4");
        assert_eq!(address_label("br-3f2a9c1d7e4b", "172.18.0.1"), "Docker");
        // OpenWrt's LAN bridge.
        assert_eq!(address_label("br-lan", "192.168.1.1"), "Private IPv4");
        assert_eq!(address_label("", "100.64.0.1"), "CGNAT");
        assert_eq!(address_label("", "169.254.1.1"), "Link-local");
        assert_eq!(address_label("", "fd00::1"), "Private IPv6");
        assert_eq!(address_label("", "fe80::1"), "Link-local");
        assert_eq!(address_label("", "127.0.0.1"), "Loopback");
    }

    #[test]
    fn one_output_gives_both_the_info_and_a_sample() {
        let output = format!("@host\nweb-01\n@kernel\nLinux 6.8.0\n{SAMPLE}");
        assert_eq!(parse_info(&output).hostname, "web-01");
        assert_eq!(
            parse_sample(&output).map(|sample| sample.cpu_count),
            Some(2)
        );
    }

    #[test]
    fn the_scripts_run_in_sh_whatever_the_login_shell() {
        let command = command_for(SAMPLE_SCRIPT);
        assert!(command.starts_with("echo "));
        assert!(command.ends_with(" || base64 -D\" | sh 2>/dev/null"));
        assert!(!command.contains('\''));
    }
}
