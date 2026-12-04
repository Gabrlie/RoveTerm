//! Shared host status samples.

use serde::Serialize;

/// Cumulative CPU time of one core or of all cores, in clock ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CpuTimes {
    /// All time.
    pub total: u64,
    /// Idle time, including I/O wait.
    pub idle: u64,
}

/// One mounted file system.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Disk {
    /// Device or source, for example `/dev/vda1`.
    pub filesystem: String,
    /// Mount point.
    pub mount: String,
    /// Size in bytes.
    pub total: u64,
    /// Used bytes.
    pub used: u64,
}

/// Cumulative counters of one network interface.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NetInterface {
    /// Interface name.
    pub name: String,
    /// Bytes received.
    pub rx: u64,
    /// Bytes sent.
    pub tx: u64,
}

/// One status sample. Byte counts are bytes; counters are cumulative.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ServerStats {
    /// Load averages over 1, 5 and 15 minutes.
    pub load: [f64; 3],
    /// All cores together.
    pub cpu: CpuTimes,
    /// Each core, in order.
    pub cpus: Vec<CpuTimes>,
    /// Online CPU cores.
    pub cores: u32,
    /// Total memory.
    pub mem_total: u64,
    /// Memory available to new work.
    pub mem_available: u64,
    /// Total swap.
    pub swap_total: u64,
    /// Free swap.
    pub swap_free: u64,
    /// Mounted file systems that hold data (pseudo file systems, loop devices and runtime
    /// mounts left out), one entry per device.
    pub disks: Vec<Disk>,
    /// Seconds since boot.
    pub uptime_secs: u64,
    /// Interfaces except loopback.
    pub interfaces: Vec<NetInterface>,
    /// `uname -sr`.
    pub kernel: String,
    /// Host name.
    pub hostname: String,
    /// Distribution name from `/etc/os-release`, when present.
    pub os: String,
    /// Latency of each segment of the path to the server, in microseconds: one entry for a
    /// direct or proxied connection, one more per jump host. See
    /// `SshConnection::hop_latency`.
    pub latency_us: Vec<u64>,
}

/// A process at the time of the sample. Unavailable numeric fields are zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProcessEntry {
    pub pid: u32,
    pub ppid: u32,
    pub user: String,
    pub cpu_percent: f32,
    pub mem_percent: f32,
    pub rss_bytes: u64,
    pub threads: u32,
    pub state: String,
    pub elapsed: String,
    pub name: String,
    pub cmdline: String,
}

/// An Internet socket and its owner, when the OS exposes one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PortEntry {
    pub protocol: String,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: Option<String>,
    pub remote_port: Option<u16>,
    pub state: String,
    pub pid: Option<u32>,
    pub process_name: Option<String>,
}

/// Availability of socket data or ownership information.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortsNote {
    PartialPermissions,
    ToolUnavailable,
}

/// Process and socket data from one host.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProcessSnapshot {
    pub captured_at_ms: u64,
    pub total_processes: u32,
    pub processes: Vec<ProcessEntry>,
    pub ports: Vec<PortEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ports_note: Option<PortsNote>,
}

impl ProcessSnapshot {
    /// Orders and caps the process list and normalizes the socket list.
    pub fn new(
        total_processes: u32,
        mut processes: Vec<ProcessEntry>,
        mut ports: Vec<PortEntry>,
        ports_note: Option<PortsNote>,
    ) -> Self {
        let total_processes =
            total_processes.max(u32::try_from(processes.len()).unwrap_or(u32::MAX));
        processes.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.rss_bytes.cmp(&a.rss_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        processes.truncate(300);
        ports.sort_by(|a, b| {
            port_key(a)
                .cmp(&port_key(b))
                .then_with(|| b.process_name.cmp(&a.process_name))
        });
        ports.dedup_by(|a, b| port_key(a) == port_key(b));
        Self {
            captured_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
            total_processes,
            processes,
            ports,
            ports_note,
        }
    }
}

type PortKey<'a> = (
    bool,
    u16,
    &'a str,
    &'a str,
    Option<&'a str>,
    Option<u16>,
    &'a str,
    Option<u32>,
);

fn port_key(port: &PortEntry) -> PortKey<'_> {
    (
        port.state != "LISTEN",
        port.local_port,
        &port.protocol,
        &port.local_addr,
        port.remote_addr.as_deref(),
        port.remote_port,
        &port.state,
        port.pid,
    )
}

/// Signals accepted by the process inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KillSignal {
    Term,
    Kill,
}

/// Socket table formats shared by the desktop and SSH providers.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum PortOutput {
    Ss,
    Netstat,
    Lsof,
    WindowsNetstat,
}

impl PortOutput {
    pub fn parse(self, text: &str) -> Vec<PortEntry> {
        match self {
            Self::Ss => text.lines().flat_map(parse_ss).collect(),
            Self::Netstat => text.lines().filter_map(parse_netstat).collect(),
            Self::Lsof => text.lines().filter_map(parse_lsof).collect(),
            Self::WindowsNetstat => text.lines().filter_map(parse_windows_netstat).collect(),
        }
    }
}

fn endpoint(text: &str) -> Option<(&str, Option<u16>)> {
    let (addr, port) = text.rsplit_once(':')?;
    let addr = addr
        .strip_prefix('[')
        .and_then(|addr| addr.strip_suffix(']'))
        .unwrap_or(addr);
    let port = if port == "*" {
        None
    } else {
        Some(port.parse().ok()?)
    };
    Some((addr, port))
}

fn socket(
    protocol: &str,
    ipv6: bool,
    local: &str,
    remote: Option<&str>,
    state: &str,
) -> Option<PortEntry> {
    let (local_addr, local_port) = endpoint(local)?;
    let (remote_addr, remote_port) = remote.and_then(endpoint).unwrap_or(("*", None));
    let protocol = match protocol.to_ascii_lowercase().as_str() {
        "tcp6" => "tcp6",
        "udp6" => "udp6",
        "tcp" if ipv6 || local_addr.contains(':') || remote_addr.contains(':') => "tcp6",
        "udp" if ipv6 || local_addr.contains(':') || remote_addr.contains(':') => "udp6",
        "tcp" => "tcp",
        "udp" => "udp",
        _ => return None,
    };
    let has_peer = remote_port.is_some_and(|port| port != 0);
    let state = match state.to_ascii_uppercase().as_str() {
        "LISTENING" => "LISTEN".into(),
        "ESTABLISHED" => "ESTAB".into(),
        "" if protocol.starts_with("udp") && has_peer => "ESTAB".into(),
        "" if protocol.starts_with("udp") => "UNCONN".into(),
        other => other.to_owned(),
    };
    Some(PortEntry {
        protocol: protocol.into(),
        local_addr: local_addr.into(),
        local_port: local_port?,
        remote_addr: has_peer.then(|| remote_addr.to_owned()),
        remote_port: remote_port.filter(|port| *port != 0),
        state,
        ..PortEntry::default()
    })
}

fn parse_ss(line: &str) -> Vec<PortEntry> {
    let mut fields = line.split_whitespace();
    let Some(port) = (|| {
        let protocol = fields.next()?;
        let state_or_queue = fields.next()?;
        let state = if state_or_queue.parse::<u32>().is_ok() {
            // Filtering by a single state can omit the state column.
            "ESTAB"
        } else {
            fields.next()?;
            state_or_queue
        };
        fields.next()?;
        socket(protocol, false, fields.next()?, fields.next(), state)
    })() else {
        return Vec::new();
    };

    let mut owners = Vec::new();
    if let Some((_, users)) = line.split_once("users:") {
        let mut remaining = users;
        while let Some((_, start)) = remaining.split_once("(\"") {
            let Some((name, details)) = start.split_once("\",pid=") else {
                break;
            };
            let Some((pid, rest)) = details.split_once(',') else {
                break;
            };
            if let Ok(pid) = pid.parse() {
                owners.push(PortEntry {
                    pid: Some(pid),
                    process_name: Some(name.to_owned()),
                    ..port.clone()
                });
            }
            remaining = rest;
        }
    }
    if owners.is_empty() {
        owners.push(port);
    }
    owners
}

fn parse_netstat(line: &str) -> Option<PortEntry> {
    let mut fields = line.split_whitespace();
    let protocol = fields.next()?;
    let local = fields.nth(2)?;
    let remote = fields.next()?;
    let state = if protocol.starts_with("tcp") {
        fields.next()?
    } else {
        ""
    };
    let mut port = socket(protocol, false, local, Some(remote), state)?;
    if let Some((pid, name)) = fields.next().and_then(|owner| owner.split_once('/')) {
        port.pid = pid.parse().ok();
        port.process_name = Some(name.to_owned());
    }
    Some(port)
}

fn parse_lsof(line: &str) -> Option<PortEntry> {
    let mut fields = line.split_whitespace();
    let name = fields.next()?;
    let pid = fields.next()?.parse().ok()?;
    let family = fields.nth(2)?;
    let protocol = fields.nth(2)?;
    let address = fields.next()?;
    let (local, remote) = address
        .split_once("->")
        .map_or((address, None), |(local, remote)| (local, Some(remote)));
    let state = fields.next().unwrap_or_default().trim_matches(['(', ')']);
    let mut port = socket(protocol, family == "IPv6", local, remote, state)?;
    port.pid = Some(pid);
    port.process_name = Some(name.to_owned());
    Some(port)
}

fn parse_windows_netstat(line: &str) -> Option<PortEntry> {
    let mut fields = line.split_whitespace();
    let protocol = fields.next()?;
    let local = fields.next()?;
    let remote = fields.next()?;
    let state = if protocol.eq_ignore_ascii_case("tcp") {
        fields.next()?
    } else {
        ""
    };
    let mut port = socket(protocol, false, local, Some(remote), state)?;
    port.pid = fields.next()?.parse().ok().filter(|pid| *pid != 0);
    Some(port)
}
