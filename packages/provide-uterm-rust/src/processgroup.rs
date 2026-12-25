// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signals to whole process groups, for the children this process leads one by.

use std::time::Duration;

pub(crate) use group::{is_alive, signal};

/// How long a group that was sent `SIGKILL` is watched until nobody is left.
const KILLED_GRACE: Duration = Duration::from_secs(10);
const KILLED_POLL: Duration = Duration::from_millis(20);

/// A signal sent to a whole process group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupSignal {
    /// Ask it to exit (`SIGTERM`).
    Terminate,
    /// Kill it (`SIGKILL`).
    Kill,
}

/// Kills a group until nobody lives in it, for [`KILLED_GRACE`] at most.
///
/// A signal reaches the processes a group has at one moment. The child of one
/// that is forking just then is not among them, and lives on when its parent
/// dies (seen on macOS: the kernel completes the fork). While it does, the
/// group's number is not given away.
pub(crate) async fn kill_the_rest(leader: i32) {
    let deadline = tokio::time::Instant::now() + KILLED_GRACE;
    while signal(leader, GroupSignal::Kill).is_ok()
        && is_alive(leader)
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(KILLED_POLL).await;
    }
}

#[cfg(unix)]
mod group {
    use std::io;

    use rustix::process::{getpgrp, kill_process_group, test_kill_process_group, Pid, Signal};

    use super::GroupSignal;

    /// Refuses the groups that must never be signalled: `init`'s (`kill(-1)`
    /// reaches every process) and this process's own.
    fn judged(leader: i32) -> io::Result<Pid> {
        // `from_raw` must not be given a negative number.
        let group = Some(leader).filter(|leader| *leader > 1);
        let group = group.and_then(Pid::from_raw);
        let group = group.filter(|&group| group != getpgrp());
        group.ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))
    }

    /// Sends the group that `leader` leads, or led, a signal.
    pub(crate) fn signal(leader: i32, signal: GroupSignal) -> io::Result<()> {
        let signal = match signal {
            GroupSignal::Terminate => Signal::TERM,
            GroupSignal::Kill => Signal::KILL,
        };
        Ok(kill_process_group(judged(leader)?, signal)?)
    }

    /// Whether anybody lives in the group. The dead that nobody has reaped do
    /// not count.
    pub(crate) fn is_alive(leader: i32) -> bool {
        judged(leader).is_ok_and(|group| test_kill_process_group(group).is_ok())
            && somebody_lives(leader)
    }

    /// Linux finds a group for as long as one of its dead is not reaped. For an
    /// orphan that is up to the first process, which in a container is often no
    /// `init` and never does it.
    #[cfg(target_os = "linux")]
    fn somebody_lives(leader: i32) -> bool {
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return true;
        };
        processes.flatten().any(|process| {
            // No text: a process may give itself any name.
            let stat = std::fs::read(process.path().join("stat")).unwrap_or_default();
            lives_in(&String::from_utf8_lossy(&stat), leader)
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn somebody_lives(_: i32) -> bool {
        true
    }

    /// Whether the line of `/proc/<pid>/stat` is of a living member of a group:
    /// `pid (name) state ppid pgrp ...`, where the name may hold anything.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn lives_in(stat: &str, leader: i32) -> bool {
        let Some((_, fields)) = stat.rsplit_once(')') else {
            return false;
        };
        let mut fields = fields.split_whitespace();
        let state = fields.next();
        let group = fields.nth(1).and_then(|group| group.parse().ok());
        group == Some(leader) && !matches!(state, Some("Z" | "X" | "x"))
    }
}

/// Process groups are a Unix notion; elsewhere only `kill_on_drop` applies,
/// as in the Go port.
#[cfg(not(unix))]
mod group {
    use std::io;

    use super::GroupSignal;

    pub(crate) fn signal(_: i32, _: GroupSignal) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub(crate) fn is_alive(_: i32) -> bool {
        false
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use rustix::process::Pid;

    use super::*;

    /// A script whose processes do little else than start the next one and
    /// exit, so that one kill rarely reaches all. It says `up` once it does.
    pub(crate) const FORKING: &str = "trap '' HUP; f() { f & }; \
        f; f; f; f; f; f; f; f; f; f; f; f; f; f; f; f; echo up; exec sleep 60";

    /// Waits until a group is empty, and sees to it if it is not in the end.
    pub(crate) async fn nobody_is_left(leader: i32) {
        let watching = async {
            while is_alive(leader) {
                tokio::time::sleep(KILLED_POLL).await;
            }
        };
        let left = tokio::time::timeout(KILLED_GRACE, watching).await.is_err();
        kill_the_rest(leader).await;
        assert!(!left, "somebody got away");
    }

    #[test]
    fn a_line_of_the_process_table_tells_who_lives_in_a_group() {
        for (stat, lives) in [
            ("7 (sh) S 1 7 7 0", true),
            ("8 (sh) R 7 7 7 0", true),
            ("8 (a ) Z 1 9 (b) D 7 7 7 0", true),
            ("8 (sh) Z 1 7 7 0", false),
            ("8 (sh) X 1 7 7 0", false),
            ("8 (sh) x 1 7 7 0", false),
            ("8 (sh) S 7 8 8 0", false),
            ("8 (sh) S 7", false),
            ("8 (sh) S 7 seven 7 0", false),
            ("8 sh S 7 7 7 0", false),
            ("", false),
        ] {
            assert_eq!(super::group::lives_in(stat, 7), lives, "{stat:?}");
        }
    }

    /// Nobody reaps an orphan where the first process is no `init`, as in most
    /// containers.
    #[test]
    fn the_dead_nobody_has_reaped_are_not_left() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("true")
            .process_group(0)
            .spawn()
            .unwrap();
        let leader = i32::try_from(child.id()).unwrap();
        let dead = rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT;
        rustix::process::waitid(rustix::process::WaitId::Pid(Pid::from_child(&child)), dead)
            .unwrap();
        assert!(!is_alive(leader));
        child.wait().unwrap();
        assert!(!is_alive(leader));
    }

    #[test]
    fn some_groups_are_never_signalled() {
        let own = rustix::process::getpgrp().as_raw_pid();
        for leader in [i32::MIN, -1, 0, 1, own] {
            let refused = signal(leader, GroupSignal::Kill).unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(!is_alive(leader));
        }
    }
}
