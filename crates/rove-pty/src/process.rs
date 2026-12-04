use std::collections::HashMap;
use std::process::{Command, Output};

use rove_session::{KillSignal, PortEntry, PortOutput, PortsNote, ProcessEntry};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind, Users};

pub(crate) fn refresh(sys: &mut System) -> Vec<ProcessEntry> {
    sys.refresh_memory();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .with_user(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_tasks(),
    );
    let users = Users::new_with_refreshed_list();
    let users: HashMap<_, _> = users.iter().map(|user| (user.id(), user.name())).collect();
    let total_memory = sys.total_memory() as f64;
    #[cfg(windows)]
    let threads = windows_threads();

    sys.processes()
        .values()
        .filter(|process| process.thread_kind().is_none())
        .map(|process| {
            let rss_bytes = process.memory();
            ProcessEntry {
                pid: process.pid().as_u32(),
                ppid: process.parent().map_or(0, Pid::as_u32),
                user: process
                    .user_id()
                    .and_then(|id| users.get(id))
                    .copied()
                    .unwrap_or_default()
                    .to_owned(),
                cpu_percent: process.cpu_usage(),
                mem_percent: if total_memory > 0.0 {
                    (rss_bytes as f64 / total_memory * 100.0) as f32
                } else {
                    0.0
                },
                rss_bytes,
                #[cfg(windows)]
                threads: threads.get(&process.pid().as_u32()).copied().unwrap_or(0),
                #[cfg(not(windows))]
                threads: thread_count(process),
                state: process.status().to_string(),
                elapsed: elapsed(process.run_time()),
                name: process.name().to_string_lossy().into_owned(),
                cmdline: process
                    .cmd()
                    .join(std::ffi::OsStr::new(" "))
                    .to_string_lossy()
                    .into_owned(),
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn thread_count(process: &sysinfo::Process) -> u32 {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: The buffer is aligned, writable and exactly the size required by PROC_PIDTASKINFO.
    let written = unsafe {
        libc::proc_pidinfo(
            process.pid().as_u32() as libc::pid_t,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written == size {
        // SAFETY: The kernel filled the entire struct, whose fields are integers.
        u32::try_from(unsafe { info.assume_init() }.pti_threadnum).unwrap_or_default()
    } else {
        0
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn thread_count(process: &sysinfo::Process) -> u32 {
    // sysinfo omits the leader from its list of Linux tasks.
    process.tasks().map_or(0, |tasks| {
        u32::try_from(tasks.len() + 1).unwrap_or(u32::MAX)
    })
}

#[cfg(windows)]
fn windows_threads() -> HashMap<u32, u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut counts = HashMap::new();
    // SAFETY: TH32CS_SNAPPROCESS ignores the PID and returns a handle owned by this call.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return counts;
    }
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: The handle is valid and entry is writable with the required dwSize.
    unsafe {
        let mut found = Process32FirstW(snapshot, &mut entry);
        while found != 0 {
            counts.insert(entry.th32ProcessID, entry.cntThreads);
            found = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    counts
}

fn elapsed(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds / 3600) % 24;
    let minutes = (seconds / 60) % 60;
    let seconds = seconds % 60;
    match (days, hours) {
        (0, 0) => format!("{minutes:02}:{seconds:02}"),
        (0, _) => format!("{hours:02}:{minutes:02}:{seconds:02}"),
        _ => format!("{days}d {hours:02}:{minutes:02}"),
    }
}

pub(crate) fn kill_process(sys: &mut System, pid: u32, signal: KillSignal) -> Result<(), String> {
    if pid < 2 {
        return Err("refusing to signal pid < 2".into());
    }
    #[cfg(unix)]
    i32::try_from(pid).map_err(|_| "pid exceeds the signed process ID range")?;
    let pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let process = sys
        .process(pid)
        .ok_or_else(|| format!("pid {pid} not found"))?;
    let signal = match signal {
        KillSignal::Term => Signal::Term,
        KillSignal::Kill => Signal::Kill,
    };
    match process.kill_with(signal) {
        Some(true) => Ok(()),
        Some(false) => Err(format!("failed to send {signal:?} to pid {pid}")),
        None => Err(format!("{signal:?} is unsupported on this platform")),
    }
}

#[cfg(target_os = "macos")]
const PORT_TOOLS: &[(&str, &[&str], PortOutput)] = &[(
    "/usr/sbin/lsof",
    &["-nP", "-iTCP", "-sTCP:LISTEN", "-iUDP"],
    PortOutput::Lsof,
)];

#[cfg(target_os = "linux")]
const PORT_TOOLS: &[(&str, &[&str], PortOutput)] = &[
    ("ss", &["-H", "-tunlp"], PortOutput::Ss),
    ("netstat", &["-tunlp"], PortOutput::Netstat),
];

#[cfg(windows)]
const PORT_TOOLS: &[(&str, &[&str], PortOutput)] =
    &[("netstat.exe", &["-ano"], PortOutput::WindowsNetstat)];

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
const PORT_TOOLS: &[(&str, &[&str], PortOutput)] = &[];

fn socket_command(program: &str, args: &[&str]) -> std::io::Result<Output> {
    let mut command = Command::new(program);
    command.args(args).env("LC_ALL", "C");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.output()
}

pub(crate) fn ports(processes: &[ProcessEntry]) -> (Vec<PortEntry>, Option<PortsNote>) {
    for &(program, args, format) in PORT_TOOLS {
        let Ok(output) = socket_command(program, args) else {
            continue;
        };
        // lsof exits with status 1 when no matching sockets are visible.
        let lsof_empty = matches!(format, PortOutput::Lsof)
            && output.status.code() == Some(1)
            && output.stderr.is_empty();
        if !output.status.success() && !lsof_empty {
            continue;
        }
        let mut ports = format.parse(&String::from_utf8_lossy(&output.stdout));
        #[cfg(target_os = "linux")]
        if matches!(format, PortOutput::Ss)
            && let Ok(output) = socket_command("ss", &["-H", "-tunp", "state", "established"])
            && output.status.success()
        {
            ports.extend(format.parse(&String::from_utf8_lossy(&output.stdout)));
        }
        let names: HashMap<_, _> = processes.iter().map(|p| (p.pid, p.name.as_str())).collect();
        for port in &mut ports {
            if port.process_name.is_none()
                && let Some(name) = port.pid.and_then(|pid| names.get(&pid))
            {
                port.process_name = Some((*name).to_owned());
            }
        }
        #[cfg(unix)]
        // SAFETY: geteuid has no arguments and returns the effective UID of this process.
        let note = (unsafe { libc::geteuid() } != 0
            && (matches!(format, PortOutput::Lsof) || ports.iter().any(|port| port.pid.is_none())))
        .then_some(PortsNote::PartialPermissions);
        #[cfg(not(unix))]
        let note = None;
        return (ports, note);
    }
    (Vec::new(), Some(PortsNote::ToolUnavailable))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalMonitor;
    use rove_session::ProcessSnapshot;

    #[test]
    fn formats_process_runtime() {
        assert_eq!(elapsed(65), "01:05");
        assert_eq!(elapsed(3_665), "01:01:05");
        assert_eq!(elapsed(90_065), "1d 01:01");
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn reads_local_processes_on_consecutive_samples() {
        let monitor = LocalMonitor::new();
        for sample in [monitor.sample_processes(), monitor.sample_processes()] {
            assert!(sample.captured_at_ms > 0);
            assert!(!sample.processes.is_empty());
            assert!(sample.processes.len() <= 300);
            assert!(sample.total_processes as usize >= sample.processes.len());
            assert!(
                sample
                    .processes
                    .iter()
                    .all(|p| !p.name.is_empty() && p.cpu_percent.is_finite())
            );
        }
        let processes = refresh(&mut System::new());
        let current = processes
            .iter()
            .find(|p| p.pid == std::process::id())
            .unwrap();
        assert!(current.rss_bytes > 0);
        assert!(current.mem_percent > 0.0);
        assert!(current.threads > 0);
        assert!(!current.cmdline.is_empty());
    }

    #[test]
    fn parses_windows_netstat_and_sorts_socket_rows() {
        let output = "  Proto  Local Address          Foreign Address        State           PID\r\n\
            TCP    [::]:445               [::]:0                 LISTENING       4\r\n\
            TCP    127.0.0.1:8080         127.0.0.1:63794        ESTABLISHED     802\r\n\
            UDP    0.0.0.0:53             *:*                                    802\r\n\
            UDP    [::]:5353              *:*                                    802\r\n";
        let sample =
            ProcessSnapshot::new(0, vec![], PortOutput::WindowsNetstat.parse(output), None);
        assert_eq!(sample.ports.len(), 4);
        let ports = sample.ports;
        assert_eq!(ports[0].state, "LISTEN");
        assert_eq!(ports[0].protocol, "tcp6");
        assert_eq!(ports[0].pid, Some(4));
        assert_eq!(ports[0].remote_port, None);
        assert_eq!(ports[1].protocol, "udp");
        assert_eq!(ports[1].state, "UNCONN");
        assert_eq!(ports[2].protocol, "udp6");
        assert_eq!(ports[3].remote_port, Some(63794));
        assert_eq!(ports[3].state, "ESTAB");
    }

    #[test]
    fn parses_macos_lsof() {
        let output = "COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\n\
            AirPlay 205 user 6u IPv6 0xa 0t0 TCP *:7000 (LISTEN)\n\
            mDNSResponder 189 _mdnsresponder 8u IPv4 0xb 0t0 UDP *:5353";
        let ports = PortOutput::Lsof.parse(output);
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[0].protocol, "tcp6");
        assert_eq!(ports[0].local_port, 7000);
        assert_eq!(ports[0].process_name.as_deref(), Some("AirPlay"));
        assert_eq!(ports[1].protocol, "udp");
        assert_eq!(ports[1].state, "UNCONN");
        assert_eq!(ports[1].pid, Some(189));
    }

    #[test]
    fn pid_zero_and_one_are_rejected_before_refresh() {
        let monitor = LocalMonitor::new();
        for pid in [0, 1] {
            assert_eq!(
                monitor.kill_process(pid, KillSignal::Kill).unwrap_err(),
                "refusing to signal pid < 2"
            );
        }
        #[cfg(unix)]
        assert!(monitor.kill_process(u32::MAX, KillSignal::Term).is_err());
    }
}
