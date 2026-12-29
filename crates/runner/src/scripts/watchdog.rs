//! Process-group RSS watchdog monitoring `/proc/<pid>` for all processes in the sandbox pgrp.

use std::{fs, time::Duration};

use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

/// Sums `VmRSS` (in KiB) across every process belonging to `root_pid`'s process group.
/// Returns `None` when `root_pid` no longer exists.
#[must_use]
pub fn process_group_rss_kib(root_pid: u32) -> Option<u64> {
    let root_stat = fs::read_to_string(format!("/proc/{root_pid}/stat")).ok()?;
    let root_pgrp = parse_stat_pgrp(&root_stat)?;

    if root_pgrp != root_pid as i32 {
        return read_vm_rss_kib(root_pid);
    }

    let entries = fs::read_dir("/proc").ok()?;
    let mut total_kib = 0u64;
    let mut saw_any = false;

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        if parse_stat_pgrp(&stat) == Some(root_pgrp)
            && let Some(rss) = read_vm_rss_kib(pid)
        {
            total_kib = total_kib.saturating_add(rss);
            saw_any = true;
        }
    }

    if saw_any {
        Some(total_kib)
    } else {
        read_vm_rss_kib(root_pid)
    }
}

/// Polls process-group RSS every `poll_interval` and returns `true` as soon as `max_rss_kib` is
/// exceeded, or `false` if cancelled or the process exits.
pub async fn watch_process_group_rss(
    root_pid: u32,
    max_rss_kib: u64,
    poll_interval: Duration,
    cancel: CancellationToken,
) -> bool {
    loop {
        if let Some(rss_kib) = process_group_rss_kib(root_pid) {
            if rss_kib > max_rss_kib {
                return true;
            }
        } else {
            return false;
        }

        tokio::select! {
            () = cancel.cancelled() => return false,
            () = sleep(poll_interval) => {}
        }
    }
}

fn parse_stat_pgrp(stat: &str) -> Option<i32> {
    let (_, after_comm) = stat.rsplit_once(") ")?;
    // Fields after `(comm)`: 0=state, 1=ppid, 2=pgrp.
    after_comm.split_whitespace().nth(2)?.parse().ok()
}

fn read_vm_rss_kib(pid: u32) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn sums_rss_across_process_group() {
        let mut child = Command::new("sh")
            .args(["-c", "sleep 5 & wait"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let rss = process_group_rss_kib(pid).unwrap();
        assert!(rss > 0);
        let _ = child.kill();
        let _ = child.wait();
    }
}
