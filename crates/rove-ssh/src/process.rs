use std::sync::Arc;

use rove_session::{KillSignal, PortOutput, PortsNote, ProcessEntry, ProcessSnapshot};

use crate::{SshConnection, SshError};

const MAX_OUTPUT: usize = 512 * 1024;

// Capture each probe's status before applying output limits so a failed ps or ss falls back.
const SCRIPT: &str = r#"export LC_ALL=C
total=$(ps -e 2>/dev/null | wc -l)
if processes=$(ps -eo pid=,ppid=,user:32=,pcpu=,pmem=,rss=,nlwp=,stat=,etime=,comm=,args= --sort=-pcpu,-rss,pid 2>/dev/null); then
    ps_kind=gnu
elif processes=$(ps -axo pid=,ppid=,user=,pcpu=,pmem=,rss=,stat=,etime=,comm=,args= 2>/dev/null); then
    ps_kind=bsd
    processes=$(printf '%s\n' "$processes" | sort -k4,4nr -k6,6nr -k1,1n)
elif processes=$(ps -o pid,ppid,user,rss,stat,comm,args 2>/dev/null) ||
     processes=$(ps w 2>/dev/null) || processes=$(ps 2>/dev/null); then
    ps_kind=busybox
    if [ "$total" -le 1 ]; then
        total=$(printf '%s\n' "$processes" | wc -l)
    fi
else
    ps_kind=none
fi
echo '===ROVE_UID==='
id -u 2>/dev/null || echo 1000
echo '===ROVE_PS_TOTAL==='
printf '%s\n' "$total"
echo '===ROVE_PS_KIND==='
printf '%s\n' "$ps_kind"
echo '===ROVE_PS==='
case "$ps_kind" in
    busybox)
        # Preserve the header of either BusyBox format; BusyBox sort often lacks -k/-h, and Rust sorts the parsed snapshot.
        printf '%s\n' "$processes" | head -n 301 | cut -b 1-1024
        ;;
    *) printf '%s\n' "$processes" | head -n 300 | cut -b 1-1024 ;;
esac
if ports=$(ss -H -tunlp 2>/dev/null); then
    ports_kind=ss
elif ports=$(netstat -tunlp 2>/dev/null) || ports=$(netstat -tunl 2>/dev/null); then
    ports_kind=netstat
elif command -v lsof >/dev/null 2>&1; then
    # lsof exits with status 1 when there are no matching sockets.
    ports=$(lsof -nP -iTCP -sTCP:LISTEN -iUDP 2>/dev/null)
    ports_kind=lsof
else
    ports_kind=none
fi
echo '===ROVE_PORTS_KIND==='
printf '%s\n' "$ports_kind"
echo '===ROVE_PORTS==='
if [ "$ports_kind" = ss ]; then
    ss -H -tunp state established 2>/dev/null | head -n 200
fi
printf '%s\n' "$ports"
"#;

/// Reads processes and sockets with one bounded SSH exec request.
pub async fn sample(connection: &Arc<SshConnection>) -> Result<ProcessSnapshot, SshError> {
    let command = format!("sh -c '{}'", SCRIPT.replace('\'', "'\\''"));
    let output = connection.exec(&command, MAX_OUTPUT).await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = if output.truncated && !text.ends_with('\n') {
        text.rsplit_once('\n').map_or("", |(complete, _)| complete)
    } else {
        &text
    };
    parse(text).ok_or_else(|| SshError::Protocol("unsupported process inspection output".into()))
}

/// Signals one process as the authenticated SSH user.
pub async fn kill_process(
    connection: &Arc<SshConnection>,
    pid: u32,
    signal: KillSignal,
) -> Result<(), SshError> {
    let command = kill_command(pid, signal)?;
    let output = connection.exec(&command, 4096).await?;
    if output.code == Some(0) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let message = [stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|message| !message.is_empty())
        .map_or_else(|| format!("kill failed for pid {pid}"), str::to_owned);
    Err(SshError::Protocol(message))
}

fn kill_command(pid: u32, signal: KillSignal) -> Result<String, SshError> {
    if pid < 2 {
        return Err(SshError::Protocol("refusing to signal pid < 2".into()));
    }
    // A PID that overflows the target's signed pid_t could signal a process group.
    let pid = i32::try_from(pid)
        .map_err(|_| SshError::Protocol("pid exceeds the signed process ID range".into()))?;
    let signal = match signal {
        KillSignal::Term => "TERM",
        KillSignal::Kill => "KILL",
    };
    Ok(format!("kill -{signal} {pid}"))
}

fn parse(text: &str) -> Option<ProcessSnapshot> {
    let (_, rest) = text.split_once("===ROVE_UID===\n")?;
    let (uid, rest) = rest.split_once("\n===ROVE_PS_TOTAL===\n")?;
    let (total, rest) = rest.split_once("\n===ROVE_PS_KIND===\n")?;
    let (ps_kind, rest) = rest.split_once("\n===ROVE_PS===\n")?;
    let (ps, rest) = rest.split_once("\n===ROVE_PORTS_KIND===\n")?;
    let (ports_kind, ports) = rest.split_once("\n===ROVE_PORTS===\n")?;

    let uid = uid.trim().parse::<u32>().ok()?;
    let total = total.trim().parse::<u32>().ok()?.saturating_sub(1);
    let processes = match ps_kind.trim() {
        "gnu" => ps.lines().filter_map(|line| parse_ps(line, true)).collect(),
        "bsd" => ps
            .lines()
            .filter_map(|line| parse_ps(line, false))
            .collect(),
        "busybox" => parse_busybox(ps),
        _ => return None,
    };
    let format = match ports_kind.trim() {
        "ss" => Some(PortOutput::Ss),
        "netstat" => Some(PortOutput::Netstat),
        "lsof" => Some(PortOutput::Lsof),
        "none" => None,
        _ => return None,
    };
    let ports = format.map_or_else(Vec::new, |format| format.parse(ports));
    let note = if format.is_none() {
        Some(PortsNote::ToolUnavailable)
    } else if uid != 0 && ports.iter().any(|port| port.pid.is_none()) {
        Some(PortsNote::PartialPermissions)
    } else {
        None
    };
    Some(ProcessSnapshot::new(total, processes, ports, note))
}

fn take_field<'a>(rest: &mut &'a str) -> Option<&'a str> {
    *rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (field, remaining) = rest.split_at(end);
    *rest = remaining;
    Some(field)
}

fn percent(field: &str) -> f32 {
    field
        .parse::<f32>()
        .ok()
        .filter(|p| p.is_finite())
        .unwrap_or_default()
}

fn rss_bytes(field: &str) -> Option<u64> {
    // BusyBox can abbreviate a large RSS with a binary-unit suffix.
    let (value, scale) = match field.as_bytes().last()? {
        b'm' | b'M' => (field.get(..field.len() - 1)?, 1024_u64.pow(2)),
        b'g' | b'G' => (field.get(..field.len() - 1)?, 1024_u64.pow(3)),
        b't' | b'T' => (field.get(..field.len() - 1)?, 1024_u64.pow(4)),
        _ => (field, 1024),
    };
    value.parse::<u64>().ok()?.checked_mul(scale)
}

fn parse_ps(mut rest: &str, has_threads: bool) -> Option<ProcessEntry> {
    Some(ProcessEntry {
        pid: take_field(&mut rest)?.parse().ok()?,
        ppid: take_field(&mut rest)?.parse().ok()?,
        user: take_field(&mut rest)?.to_owned(),
        cpu_percent: percent(take_field(&mut rest)?),
        mem_percent: percent(take_field(&mut rest)?),
        rss_bytes: rss_bytes(take_field(&mut rest)?)?,
        threads: if has_threads {
            take_field(&mut rest)?.parse().ok()?
        } else {
            0
        },
        state: take_field(&mut rest)?.to_owned(),
        elapsed: take_field(&mut rest)?.to_owned(),
        name: take_field(&mut rest)?.to_owned(),
        cmdline: rest.trim_start().to_owned(),
    })
}

fn parse_busybox(ps: &str) -> Vec<ProcessEntry> {
    let mut lines = ps.lines();
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let columns: Vec<_> = header.split_whitespace().collect();
    lines
        .filter_map(|line| parse_busybox_row(&columns, line))
        .collect()
}

fn parse_busybox_row(columns: &[&str], mut rest: &str) -> Option<ProcessEntry> {
    let mut process = ProcessEntry::default();
    let (last, columns) = columns.split_last()?;
    for &column in columns {
        let value = take_field(&mut rest)?;
        match column {
            "PID" => process.pid = value.parse().ok()?,
            "PPID" => process.ppid = value.parse().ok()?,
            "USER" | "UID" => process.user = value.to_owned(),
            "RSS" => process.rss_bytes = rss_bytes(value)?,
            "STAT" | "S" => {
                let mut state = value.to_owned();
                // OpenWrt BusyBox `ps w` can separate nice modifiers with a space (e.g. `S <`, `S N`).
                let mut peek = rest;
                if let Some(extra) = take_field(&mut peek)
                    && matches!(extra, "<" | "N")
                    && !peek.trim_start().is_empty()
                {
                    state.push_str(extra);
                    rest = peek;
                }
                process.state = state;
            }
            "COMMAND" | "COMM" => process.name = value.to_owned(),
            _ => {}
        }
    }
    if matches!(*last, "CMD" | "COMMAND" | "ARGS") {
        process.cmdline = rest.trim_start().to_owned();
        if process.name.is_empty() {
            process.name = take_field(&mut rest)?
                .rsplit('/')
                .next()?
                .trim_matches(['[', ']'])
                .to_owned();
        }
    }
    (process.pid != 0).then_some(process)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        uid: u32,
        total: u32,
        kind: &str,
        ps: &str,
        ports_kind: &str,
        ports: &str,
    ) -> ProcessSnapshot {
        parse(&format!(
            "===ROVE_UID===\n{uid}\n===ROVE_PS_TOTAL===\n{total}\n===ROVE_PS_KIND===\n{kind}\n===ROVE_PS===\n{ps}\n===ROVE_PORTS_KIND===\n{ports_kind}\n===ROVE_PORTS===\n{ports}\n"
        )).unwrap()
    }

    #[test]
    fn gnu_ps_fields_order_and_cap() {
        let mut ps = String::from(
            "3 1 daemon 32.5 1.0 1024 2 Sl 00:10 worker /usr/bin/worker --label two words\n\
             2 1 root 32.5 2.0 2048 4 R 02:10 systemd [systemd]\n\
             1 0 root 32.5 2.0 2048 4 S 01:42 systemd /sbin/init\n\
             invalid process row\n",
        );
        for pid in 4..=303 {
            ps.push_str(&format!("{pid} 1 root 0.1 0.1 7 1 S 00:02 task task\n"));
        }
        let sample = snapshot(0, 350, "gnu", &ps, "none", "");
        assert!(sample.captured_at_ms > 0);
        assert_eq!(sample.total_processes, 349);
        assert_eq!(sample.processes.len(), 300);
        assert_eq!(
            sample.processes[..3]
                .iter()
                .map(|p| p.pid)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(
            sample.processes[2],
            ProcessEntry {
                pid: 3,
                ppid: 1,
                user: "daemon".into(),
                cpu_percent: 32.5,
                mem_percent: 1.0,
                rss_bytes: 1024 * 1024,
                threads: 2,
                state: "Sl".into(),
                elapsed: "00:10".into(),
                name: "worker".into(),
                cmdline: "/usr/bin/worker --label two words".into(),
            }
        );
    }

    #[test]
    fn bsd_ps_fields_without_thread_count() {
        let sample = snapshot(
            501,
            0,
            "bsd",
            "19 1 root 0.2 0.3 4500 Ss 1-04:03:02 /usr/libexec/logd /usr/libexec/logd -d",
            "lsof",
            "",
        );
        let process = &sample.processes[0];
        assert_eq!(sample.total_processes, 1);
        assert_eq!(process.rss_bytes, 4500 * 1024);
        assert_eq!(process.threads, 0);
        assert_eq!(process.elapsed, "1-04:03:02");
        assert_eq!(process.name, "/usr/libexec/logd");
        assert_eq!(process.cmdline, "/usr/libexec/logd -d");
        assert_eq!(sample.ports_note, None);
    }

    #[test]
    fn busybox_alpine_supports_configured_and_wide_ps() {
        let custom = snapshot(
            1000,
            2,
            "busybox",
            "PID PPID USER RSS STAT COMMAND COMMAND\n 39 1 root 12m S nginx nginx -g daemon off;",
            "none",
            "",
        );
        let process = &custom.processes[0];
        assert_eq!(process.pid, 39);
        assert_eq!(process.ppid, 1);
        assert_eq!(process.rss_bytes, 12 * 1024 * 1024);
        assert_eq!(process.cmdline, "nginx -g daemon off;");
        assert_eq!(process.state, "S");
        assert_eq!(process.cpu_percent, 0.0);

        for ps in [
            "PID USER TIME COMMAND\n21 root 0:02 /usr/sbin/sshd -D",
            "PID USER VSZ STAT COMMAND\n21 root 2320 S /usr/sbin/sshd -D",
            "PID USER VSZ STAT COMMAND\n21 root 2320 S < /usr/sbin/sshd -D",
        ] {
            let sample = snapshot(1000, 0, "busybox", ps, "none", "");
            assert_eq!(sample.total_processes, 1);
            assert_eq!(sample.processes[0].name, "sshd");
            assert_eq!(sample.processes[0].cmdline, "/usr/sbin/sshd -D");
            assert_eq!(sample.processes[0].rss_bytes, 0);
        }

        let openwrt_netstat = "Active Internet connections (only servers)\n\
            Proto Recv-Q Send-Q Local Address           Foreign Address         State\n\
            tcp        0      0 0.0.0.0:80              0.0.0.0:*               LISTEN\n\
            tcp        0      0 :::22                   :::*                    LISTEN\n\
            udp        0      0 0.0.0.0:53              0.0.0.0:*\n";
        let openwrt_ports = snapshot(0, 1, "busybox", "", "netstat", openwrt_netstat);
        assert_eq!(openwrt_ports.ports.len(), 3);
        assert_eq!(openwrt_ports.ports[0].local_port, 22);
        assert_eq!(openwrt_ports.ports[0].protocol, "tcp6");
        assert_eq!(openwrt_ports.ports[1].local_port, 80);
        assert_eq!(openwrt_ports.ports[2].local_port, 53);
        assert_eq!(openwrt_ports.ports[2].state, "UNCONN");
    }

    #[test]
    fn ss_distinguishes_ipv6_and_socket_owners() {
        let ports = r#"tcp LISTEN 0 511 0.0.0.0:80 0.0.0.0:* users:(("nginx",pid=123,fd=6),("nginx",pid=123,fd=7),("nginx worker",pid=126,fd=6))
tcp LISTEN 0 128 [::]:443 [::]:* users:(("https",pid=50,fd=3))
tcp LISTEN 0 64 [::1]:8080 [::]:*
udp UNCONN 0 0 [fe80::1%eth0]:53 [::]:*
tcp 0 0 127.0.0.1:5432 127.0.0.1:41290 users:(("postgres",pid=55,fd=7))
tcp ESTAB 0 0 127.0.0.1:5432 127.0.0.1:41290 users:(("postgres",pid=55,fd=7))"#;
        let root = snapshot(0, 1, "gnu", "", "ss", ports);
        assert_eq!(root.ports_note, None);
        let sample = snapshot(1000, 1, "gnu", "", "ss", ports);
        assert_eq!(sample.ports_note, Some(PortsNote::PartialPermissions));
        assert_eq!(sample.ports, root.ports);
        assert_eq!(sample.ports.len(), 6);
        assert_eq!(sample.ports[0].pid, Some(123));
        assert_eq!(sample.ports[1].pid, Some(126));
        assert_eq!(
            sample.ports[1].process_name.as_deref(),
            Some("nginx worker")
        );
        assert_eq!(sample.ports[2].protocol, "tcp6");
        assert_eq!(sample.ports[2].local_addr, "::");
        assert_eq!(sample.ports[3].local_addr, "::1");
        assert_eq!(sample.ports[4].protocol, "udp6");
        assert_eq!(sample.ports[4].local_addr, "fe80::1%eth0");
        assert_eq!(sample.ports[4].remote_addr, None);
        assert_eq!(sample.ports[5].remote_port, Some(41290));
        assert_eq!(sample.ports[5].state, "ESTAB");
    }

    #[test]
    fn netstat_listeners_and_established_sockets() {
        let ports = "Proto Recv-Q Send-Q Local Address Foreign Address State PID/Program name\n\
            tcp6 0 0 :::22 :::* LISTEN 5/sshd\n\
            tcp 0 0 127.0.0.1:80 127.0.0.1:62134 ESTABLISHED 123/nginx\n\
            udp 0 0 0.0.0.0:53 0.0.0.0:* -";
        let sample = snapshot(1000, 1, "gnu", "", "netstat", ports);
        assert_eq!(sample.ports.len(), 3);
        assert_eq!(sample.ports[0].local_addr, "::");
        assert_eq!(sample.ports[0].process_name.as_deref(), Some("sshd"));
        assert_eq!(sample.ports[1].state, "UNCONN");
        assert_eq!(sample.ports[2].state, "ESTAB");
        assert_eq!(sample.ports[2].remote_port, Some(62134));
        assert_eq!(sample.ports_note, Some(PortsNote::PartialPermissions));
    }

    #[test]
    fn lsof_preserves_protocol_family_for_wildcard_address() {
        let ports = "COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\n\
            sshd 5 root 4u IPv6 0x2 0t0 TCP *:22 (LISTEN)\n\
            dns 9 root 6u IPv4 0x3 0t0 UDP 127.0.0.1:53->127.0.0.1:5353";
        let sample = snapshot(501, 1, "bsd", "", "lsof", ports);
        assert_eq!(sample.ports.len(), 2);
        assert_eq!(sample.ports[0].protocol, "tcp6");
        assert_eq!(sample.ports[0].local_addr, "*");
        assert_eq!(sample.ports[0].state, "LISTEN");
        assert_eq!(sample.ports[1].state, "ESTAB");
        assert_eq!(sample.ports[1].remote_port, Some(5353));
        assert_eq!(sample.ports_note, None);
    }

    #[test]
    fn missing_socket_tools_and_malformed_output() {
        let sample = snapshot(0, 0, "gnu", "", "none", "");
        assert_eq!(sample.total_processes, 0);
        assert_eq!(sample.ports_note, Some(PortsNote::ToolUnavailable));
        assert!(sample.ports.is_empty());
        assert!(parse("no sections").is_none());
    }

    #[test]
    fn restricts_kill_to_positive_single_process_ids() {
        for pid in [0, 1] {
            assert!(matches!(
                kill_command(pid, KillSignal::Term),
                Err(SshError::Protocol(message)) if message == "refusing to signal pid < 2"
            ));
        }
        assert!(kill_command(u32::MAX, KillSignal::Kill).is_err());
        assert_eq!(kill_command(42, KillSignal::Term).unwrap(), "kill -TERM 42");
        assert_eq!(kill_command(42, KillSignal::Kill).unwrap(), "kill -KILL 42");
    }
}
