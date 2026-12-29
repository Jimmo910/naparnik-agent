//! Decide once at startup. A session can outlive the command that started it.

use std::collections::HashSet;

use naparnik_core::config::SystemEnv;
use naparnik_tools::command::Activity;

pub(crate) fn report(
    warning: &naparnik_core::sandbox::MarkerWarning,
    notice: impl FnOnce(&str) -> bool,
) {
    warning.report(Activity::warning(), |message| {
        notice(&format!("{}: {message}", crate::text::WARNING))
    });
}

pub(crate) fn child_command() -> bool {
    #[cfg(windows)]
    if naparnik_winsandbox::restricted_by(naparnik_core::sandbox::windows::is_ours).unwrap_or(false)
    {
        return true;
    }
    SystemEnv::is_child_command() || active_ancestor()
}

/// Visit each ancestor once. Include our own PID in the cycle guard.
fn walk(
    mut pid: u32,
    mut parent: impl FnMut(u32) -> Option<u32>,
    active: impl Fn(u32) -> bool,
) -> bool {
    let mut seen = HashSet::from([pid]);
    while let Some(next) = parent(pid) {
        if next == 0 || !seen.insert(next) {
            break;
        }
        if active(next) {
            return true;
        }
        pid = next;
    }
    false
}

#[cfg(target_os = "linux")]
fn active_ancestor() -> bool {
    let parent = |pid| {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        from_stat(&stat)
    };
    walk(std::process::id(), parent, Activity::active)
}

#[cfg(any(target_os = "linux", test))]
fn from_stat(stat: &[u8]) -> Option<u32> {
    // comm can contain ')' and arbitrary bytes. Field 3 is state, field 4 PPID.
    let end = stat.iter().rposition(|b| *b == b')')?;
    let fields = std::str::from_utf8(&stat[end + 1..]).ok()?;
    fields.split_ascii_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn active_ancestor() -> bool {
    let Ok(snapshot) = std::process::Command::new("/bin/ps")
        .env_clear()
        .args(["-A", "-o", "pid=,ppid="])
        .output()
    else {
        return false;
    };
    let rows = String::from_utf8_lossy(&snapshot.stdout);
    let parents: std::collections::HashMap<u32, u32> = rows.lines().filter_map(from_ps).collect();
    walk(
        std::process::id(),
        |pid| parents.get(&pid).copied(),
        Activity::active,
    )
}

#[cfg(any(target_os = "macos", test))]
fn from_ps(row: &str) -> Option<(u32, u32)> {
    let mut fields = row.split_ascii_whitespace();
    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
}

#[cfg(windows)]
fn active_ancestor() -> bool {
    use naparnik_winsandbox::ancestry::{created, parents};

    let pid = std::process::id();
    let (Some(parents), Some(mut start)) = (parents(), created(pid)) else {
        return false;
    };
    let parent = |child| {
        let pid = *parents.get(&child)?;
        let older = created(pid)?;
        if older > start {
            return None;
        }
        start = older;
        Some(pid)
    };
    walk(pid, parent, Activity::active)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn active_ancestor() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_live_ancestors_count_and_the_walk_is_bounded() {
        assert!(!walk(5, |_| None, |_| true));
        assert!(!walk(5, |_| Some(5), |_| true));
        assert!(!walk(5, |_| Some(0), |_| true));
        assert!(walk(5, |pid| pid.checked_sub(1), |pid| pid == 2));
        assert!(!walk(5, |pid| pid.checked_sub(1), |pid| pid == 6));
        let mut steps = 0;
        let cycle = |pid| {
            steps += 1;
            Some(10 - pid)
        };
        assert!(!walk(4, cycle, |_| false));
        assert_eq!(steps, 2);
        assert!(!walk(4, |pid| Some(10 - pid), |pid| pid == 4));
    }

    #[test]
    fn checks_the_whole_readable_chain() {
        let parent = |pid: u32| pid.checked_sub(1);
        assert!(walk(250, parent, |pid| pid == 1));
        assert!(!walk(250, parent, |_| false));
        assert!(!walk(250, |pid| (pid > 10).then_some(pid - 1), |_| false));
    }

    #[test]
    fn pid_fields_do_not_depend_on_process_names() {
        assert_eq!(from_stat(b"10 (name) \xff) S 42 1 2"), Some(42));
        assert_eq!(from_stat(b"10 (x) S"), None);
        assert_eq!(from_ps("   10    42 "), Some((10, 42)));
        assert_eq!(from_ps("PID PPID"), None);
    }
}
