//! Server status for the status panel: one `exec` reads load, CPU counters, memory, root disk,
//! uptime and network counters from a Linux server's `/proc`. Counters are cumulative; callers
//! derive CPU usage and throughput from two samples.

use std::sync::Arc;

use crate::{SshConnection, SshError, os::specialized_os};

pub use rove_session::{CpuTimes, Disk, NetInterface, ServerStats};

/// Script run on the server. Sections are separated by `---` lines, in the order parsed by
/// [`parse`]. Only reads files and runs read-only tools. Compatible with BusyBox / OpenWrt / Kwrt.
const SCRIPT: &str = "export LC_ALL=C; \
cat /proc/loadavg; echo ---; \
grep '^cpu' /proc/stat; echo ---; \
grep -E '^(MemTotal|MemAvailable|MemFree|Buffers|Cached|SwapTotal|SwapFree):' /proc/meminfo; echo ---; \
(df -kP 2>/dev/null || df -k 2>/dev/null); echo ---; \
cat /proc/uptime; echo ---; \
cat /proc/net/dev; echo ---; \
(nproc 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null || true); echo ---; \
uname -sr; (cat /proc/sys/kernel/hostname 2>/dev/null || uname -n 2>/dev/null || hostname 2>/dev/null); echo ---; \
grep '^PRETTY_NAME=' /etc/os-release 2>/dev/null | head -n 1; \
grep '^DISTRIB_DESCRIPTION=' /etc/openwrt_release 2>/dev/null | head -n 1; echo ---; \
pveversion 2>/dev/null; echo '==FNOS=='; [ -d /usr/trim ] && echo trim; \
cat /etc/fn-os-release /etc/trim_version /usr/trim/etc/version 2>/dev/null; true";

/// Largest accepted output of [`SCRIPT`].
const MAX_OUTPUT: usize = 64 * 1024;

/// Samples the server behind `connection`. Fails with [`SshError::Protocol`] when the output is
/// not what a Linux server prints (the panel then reports the server as unsupported).
pub async fn sample(connection: &Arc<SshConnection>) -> Result<ServerStats, SshError> {
    let command = format!("sh -c '{}'", SCRIPT.replace('\'', "'\\''"));
    let (output, latency) = tokio::join!(
        connection.exec(&command, MAX_OUTPUT),
        connection.hop_latency()
    );
    let mut stats = parse(&String::from_utf8_lossy(&output?.stdout))
        .ok_or_else(|| SshError::Protocol("unsupported server status output".into()))?;
    stats.latency_us = latency?;
    Ok(stats)
}

fn number<T: std::str::FromStr>(text: Option<&str>) -> Option<T> {
    text?.trim().parse().ok()
}

/// Parses one `/proc/stat` cpu line into times.
fn cpu_times(line: &str) -> Option<CpuTimes> {
    let ticks: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|value| value.parse().ok())
        .collect();
    (ticks.len() >= 5).then(|| CpuTimes {
        total: ticks.iter().sum(),
        idle: ticks[3] + ticks[4],
    })
}

/// File systems that only exist in memory or for the system's own bookkeeping.
const PSEUDO_FILESYSTEMS: [&str; 9] = [
    "tmpfs", "devtmpfs", "overlay", "shm", "udev", "none", "efivarfs", "cgroup", "proc",
];

/// Whether a `df` row describes storage worth showing.
fn is_data_disk(filesystem: &str, mount: &str) -> bool {
    // OpenWrt / Kwrt routers commonly mount their writable root filesystem as `overlay` at `/`.
    let overlay_root = filesystem == "overlay" && mount == "/";
    (overlay_root || !PSEUDO_FILESYSTEMS.contains(&filesystem))
        && !filesystem.starts_with("/dev/loop")
        && !["/dev", "/run", "/sys", "/proc", "/snap", "/var/lib/docker"]
            .iter()
            .any(|prefix| mount == *prefix || mount.starts_with(&format!("{prefix}/")))
}

fn unquote_release(value: &str) -> &str {
    let value = value.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

/// Parses the output of [`SCRIPT`].
fn parse(text: &str) -> Option<ServerStats> {
    let sections: Vec<&str> = text.splitn(10, "---\n").collect();
    let [
        load,
        cpu,
        mem,
        disk,
        uptime,
        net,
        cores,
        system,
        os,
        extra @ ..,
    ] = sections.as_slice()
    else {
        return None;
    };
    let mut stats = ServerStats::default();

    let mut load = load.split_whitespace();
    for slot in &mut stats.load {
        *slot = number(load.next())?;
    }

    for line in cpu.lines() {
        let label = line.split_whitespace().next().unwrap_or_default();
        if label == "cpu" {
            stats.cpu = cpu_times(line)?;
        } else if label.starts_with("cpu") {
            stats.cpus.extend(cpu_times(line));
        }
    }
    if stats.cpu.total == 0 {
        return None;
    }

    let mut mem_available = None;
    let mut mem_free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    for line in mem.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let Some(kib) = number::<u64>(parts.next()) else {
            continue;
        };
        let bytes = kib * 1024;
        match name {
            "MemTotal:" => stats.mem_total = bytes,
            "MemAvailable:" => mem_available = Some(bytes),
            "MemFree:" => mem_free = bytes,
            "Buffers:" => buffers = bytes,
            "Cached:" => cached = bytes,
            "SwapTotal:" => stats.swap_total = bytes,
            "SwapFree:" => stats.swap_free = bytes,
            _ => {}
        }
    }
    stats.mem_available = mem_available.unwrap_or_else(|| {
        mem_free
            .saturating_add(buffers)
            .saturating_add(cached)
            .min(stats.mem_total)
    });

    // BusyBox `df -k` without `-P` wraps long device names onto their own line before the numbers.
    let mut wrapped_fs: Option<&str> = None;
    for line in disk.lines() {
        let mut fields: Vec<&str> = line.split_whitespace().collect();
        if fields.is_empty() {
            continue;
        }
        if fields.len() == 1 {
            wrapped_fs = Some(fields[0]);
            continue;
        }
        if let Some(prev_fs) = wrapped_fs.take() {
            if fields[0].parse::<u64>().is_ok() {
                fields.insert(0, prev_fs);
            }
        }
        let [filesystem, blocks, used, _available, _capacity, mount @ ..] = fields.as_slice()
        else {
            continue;
        };
        // Mount points may contain spaces.
        let mount = mount.join(" ");
        let (Ok(blocks), Ok(used)) = (blocks.parse::<u64>(), used.parse::<u64>()) else {
            continue;
        };
        if blocks == 0 || !is_data_disk(filesystem, &mount) {
            continue;
        }
        // A device mounted several times (bind mounts) is shown once, at its first mount.
        if stats
            .disks
            .iter()
            .any(|disk| disk.filesystem == *filesystem)
        {
            continue;
        }
        stats.disks.push(Disk {
            filesystem: (*filesystem).to_owned(),
            mount,
            total: blocks * 1024,
            used: used * 1024,
        });
    }

    let uptime: f64 = number(uptime.split_whitespace().next())?;
    stats.uptime_secs = uptime as u64;

    for line in net.lines() {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name == "lo" {
            continue;
        }
        let counters: Vec<u64> = counters
            .split_whitespace()
            .filter_map(|value| value.parse().ok())
            .collect();
        if counters.len() >= 9 {
            stats.interfaces.push(NetInterface {
                name: name.to_owned(),
                rx: counters[0],
                tx: counters[8],
            });
        }
    }

    stats.cores = number::<u32>(Some(cores))
        .filter(|&n| n > 0)
        .or_else(|| u32::try_from(stats.cpus.len()).ok().filter(|&n| n > 0))
        .unwrap_or(1);
    let mut system = system.lines();
    stats.kernel = system.next().unwrap_or_default().trim().to_owned();
    stats.hostname = system.next().unwrap_or_default().trim().to_owned();
    stats.os = os
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("PRETTY_NAME=")
                .map(unquote_release)
                .filter(|name| !name.is_empty())
        })
        .or_else(|| {
            os.lines().find_map(|line| {
                line.trim()
                    .strip_prefix("DISTRIB_DESCRIPTION=")
                    .map(unquote_release)
                    .filter(|name| !name.is_empty())
            })
        })
        .unwrap_or_default()
        .to_owned();
    let extra = extra.first().copied().unwrap_or_default();
    if let Some((_, name)) = specialized_os(&stats.kernel, extra, None, &stats.os) {
        stats.os = name;
    }
    Some(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "0.52 0.58 0.59 2/1203 41234\n---\n\
cpu  4705 150 1120 16250 520 0 30 0 0 0\n\
cpu0 2400 70 560 8100 260 0 15 0 0 0\n\
cpu1 2305 80 560 8150 260 0 15 0 0 0\n---\n\
MemTotal:       16314432 kB\nMemAvailable:    9123456 kB\nSwapTotal:       2097148 kB\nSwapFree:        2097148 kB\n---\n\
/dev/vda3      527322108 476133332  29719988      95% /\n\
tmpfs            1631444      1200   1630244       1% /run\n\
/dev/vda2        1046508      6220   1040288       1% /boot/efi\n\
/dev/vdb1      104806400  10240000  94566400      10% /data/my files\n\
/dev/vda3      527322108 476133332  29719988      95% /var/bind\n\
/dev/loop0         65536     65536         0     100% /snap/core/1\n---\n\
86400.53 340000.12\n---\n\
    lo: 1000 10 0 0 0 0 0 0 1000 10 0 0 0 0 0 0\n  eth0: 5000 40 0 0 0 0 0 0 7000 50 0 0 0 0 0 0\n docker0: 10 1 0 0 0 0 0 0 20 1 0 0 0 0 0 0\n---\n\
2\n---\n\
Linux 6.8.0-147-generic\nnetcup\n---\n\
PRETTY_NAME=\"Ubuntu 24.04.4 LTS\"\n";

    #[test]
    fn parses_a_linux_sample() {
        let stats = parse(SAMPLE).unwrap();
        assert_eq!(stats.load, [0.52, 0.58, 0.59]);
        assert_eq!(stats.cpu.total, 4705 + 150 + 1120 + 16250 + 520 + 30);
        assert_eq!(stats.cpu.idle, 16250 + 520);
        assert_eq!(stats.cpus.len(), 2);
        assert_eq!(stats.cpus[1].idle, 8150 + 260);
        assert_eq!(stats.mem_total, 16314432 * 1024);
        assert_eq!(stats.cores, 2);
        let mounts: Vec<&str> = stats.disks.iter().map(|disk| disk.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/boot/efi", "/data/my files"]);
        assert_eq!(stats.disks[0].used, 476133332 * 1024);
        let names: Vec<&str> = stats
            .interfaces
            .iter()
            .map(|net| net.name.as_str())
            .collect();
        assert_eq!(names, ["eth0", "docker0"]);
        assert_eq!(
            (stats.interfaces[0].rx, stats.interfaces[0].tx),
            (5000, 7000)
        );
        assert_eq!(stats.uptime_secs, 86400);
        assert_eq!(stats.kernel, "Linux 6.8.0-147-generic");
        assert_eq!(stats.hostname, "netcup");
        assert_eq!(stats.os, "Ubuntu 24.04.4 LTS");
    }

    #[test]
    fn tolerates_a_missing_os_release_and_rejects_other_output() {
        let without_os = SAMPLE.split("PRETTY_NAME").next().unwrap();
        assert_eq!(parse(without_os).unwrap().os, "");
        assert_eq!(parse("not linux\n"), None);
        assert_eq!(parse(&SAMPLE.replace("0.52", "x")), None);
    }
    #[test]
    fn detects_proxmox_and_fnos_in_status_samples() {
        for (extra, expected) in [
            ("pve-manager/8.2.4/abc\n==FNOS==\n", "Proxmox VE 8.2.4"),
            ("==FNOS==\ntrim\n0.8.41\n", "fnOS 0.8.41"),
            ("==FNOS==\nVERSION_ID='1.0'\n", "fnOS 1.0"),
            ("==FNOS==\n", "Ubuntu 24.04.4 LTS"),
        ] {
            assert_eq!(
                parse(&format!("{SAMPLE}---\n{extra}")).unwrap().os,
                expected
            );
        }
        for (suffix, expected) in [("-pve", "Proxmox VE"), ("-trim", "fnOS")] {
            assert_eq!(
                parse(&SAMPLE.replace("-generic", suffix)).unwrap().os,
                expected
            );
        }
    }

    #[test]
    fn parses_openwrt_and_kwrt_busybox_samples() {
        let openwrt = "0.14 0.18 0.12 1/98 5432\n---\n\
cpu  1200 0 800 9000 100 0 50 0 0 0\n\
cpu0 600 0 400 4500 50 0 25 0 0 0\n\
cpu1 600 0 400 4500 50 0 25 0 0 0\n---\n\
MemTotal:         512000 kB\n\
MemFree:          180000 kB\n\
Buffers:           20000 kB\n\
Cached:           100000 kB\n\
SwapTotal:             0 kB\n\
SwapFree:              0 kB\n\
\n---\n\
Filesystem           1K-blocks      Used Available Use% Mounted on\n\
overlay                 204800     40960    163840  20% /\n\
tmpfs                   256000      1200    254800   0% /tmp\n\
/dev/very/long/mtdblock-device-name\n\
                        102400     51200     51200  50% /mnt/data\n---\n\
12345.67 20000.00\n---\n\
Inter-|   Receive                                                |  Transmit\n\
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n\
    lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n\
br-lan: 9000 80 0 0 0 0 0 0 4000 40 0 0 0 0 0 0\n---\n\
\n---\n\
Linux 6.6.73\nOpenWrt\n---\n\
DISTRIB_DESCRIPTION='Kwrt 24.10.0 r28427'\n";

        let stats = parse(openwrt).unwrap();
        assert_eq!(stats.cores, 2);
        assert_eq!(stats.mem_total, 512000 * 1024);
        assert_eq!(stats.mem_available, 300000 * 1024);
        assert_eq!(stats.hostname, "OpenWrt");
        assert_eq!(stats.os, "Kwrt 24.10.0 r28427");
        let mounts: Vec<&str> = stats.disks.iter().map(|disk| disk.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/mnt/data"]);
        let ifaces: Vec<&str> = stats.interfaces.iter().map(|net| net.name.as_str()).collect();
        assert_eq!(ifaces, ["br-lan"]);
    }
}
