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

/// Kills a group until nobody is left in it, for [`KILLED_GRACE`] at most. Its
/// leader must be reaped, or be so meanwhile, as on Linux the group has it as a
/// member until then.
///
/// A signal reaches the processes a group has at one moment. The child of one
/// that is forking just then is not among them, and lives on when its parent
/// dies (seen on macOS: the kernel completes the fork). While it does, the
/// group's number is not given away.
pub(crate) async fn kill_the_rest(leader: i32) {
    let deadline = tokio::time::Instant::now() + KILLED_GRACE;
    while signal(leader, GroupSignal::Kill).is_ok() && tokio::time::Instant::now() < deadline {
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

    pub(crate) fn is_alive(leader: i32) -> bool {
        judged(leader).is_ok_and(|group| test_kill_process_group(group).is_ok())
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
    fn some_groups_are_never_signalled() {
        let own = rustix::process::getpgrp().as_raw_pid();
        for leader in [i32::MIN, -1, 0, 1, own] {
            let refused = signal(leader, GroupSignal::Kill).unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(!is_alive(leader));
        }
    }
}
