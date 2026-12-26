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
    let killing = async {
        while is_alive(leader) {
            // Nobody left to send it to is what is wanted.
            let _ = signal(leader, GroupSignal::Kill);
            tokio::time::sleep(KILLED_POLL).await;
        }
    };
    let _ = tokio::time::timeout(KILLED_GRACE, killing).await;
}

#[cfg(unix)]
mod group {
    use std::io;
    use std::path::Path;

    use rustix::process::{getpgrp, kill_process_group, test_kill_process_group, Pid, Signal};

    use super::GroupSignal;

    /// Refuses the groups that must never be signalled: `init`'s (`kill(-1)`
    /// reaches every process) and this process's own.
    ///
    /// The tests ask this, and never [`signal`], about such a group: with this
    /// function wrong, they would otherwise end every process of whoever runs
    /// them.
    pub(super) fn judged(leader: i32) -> io::Result<Pid> {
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
            && somebody_lives(Path::new("/proc"), leader)
    }

    /// Linux finds a group for as long as one of its dead is not reaped. For an
    /// orphan that is up to the first process, which in a container is often no
    /// `init` and never does it.
    ///
    /// Where there is no process table to read, as on macOS, the system's word
    /// stands: there the dead are not found.
    pub(super) fn somebody_lives(table: &Path, leader: i32) -> bool {
        let Ok(processes) = std::fs::read_dir(table) else {
            return true;
        };
        processes.flatten().any(|process| {
            // No text: a process may give itself any name.
            let stat = std::fs::read(process.path().join("stat")).unwrap_or_default();
            lives_in(&String::from_utf8_lossy(&stat), leader)
        })
    }

    /// Whether the line of `/proc/<pid>/stat` is of a living member of a group:
    /// `pid (name) state ppid pgrp ...`, where the name may hold anything.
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

// Two attributes, so that `cargo mutants` knows this for a test.
#[cfg(test)]
#[cfg(unix)]
pub(crate) mod tests {
    use rustix::process::Pid;

    use super::*;

    /// A script whose processes do little else than start the next one and
    /// exit, so that one kill rarely reaches all. It says `up` once it does.
    ///
    /// It ends by itself: whoever tests killing may be killed first, or not be
    /// able to kill, and this would go on for good. The last of each row stays
    /// for longer than [`KILLED_GRACE`], or nobody would notice that it got
    /// away. The rows are shortest on Linux: no fork is completed there while a
    /// kill is pending, so that one kill does reach all, and in a container
    /// whose first process is no `init` all that ever ran stay in a process
    /// table which others share.
    pub(crate) fn forking() -> String {
        let count = if cfg!(target_os = "linux") { 3 } else { FORKS };
        format!(
            "trap '' HUP; f() {{ [ $1 -gt 0 ] || exec sleep 20; f $(($1 - 1)) & }}; n={count}; \
             for i in 1 2 3 4 5 6 7 8; do f $n & done; echo up; exec sleep 60"
        )
    }
    const FORKS: u32 = 60;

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

    /// Only [`group::judged`] is asked, which sends nothing. No test may hand
    /// [`signal`] such a number.
    #[test]
    fn some_groups_are_never_signalled() {
        let own = rustix::process::getpgrp().as_raw_pid();
        for leader in [i32::MIN, -1, 0, 1, own] {
            let refused = super::group::judged(leader).unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        }
        for leader in [2, own + 1, i32::MAX] {
            let judged = super::group::judged(leader).unwrap();
            assert_eq!(judged.as_raw_pid(), leader);
        }
    }

    #[test]
    fn the_process_table_is_searched_for_somebody_alive() {
        let table = tempfile::tempdir().unwrap();
        let lives = |leader| super::group::somebody_lives(table.path(), leader);
        for (pid, stat) in [
            ("7", &b"7 (sh) Z 1 7 7 0"[..]),
            ("8", b"8 (\xff\xfe) S 1 8 8 0"),
            ("9", b"9 (sh) S 1 8 8 0"),
        ] {
            std::fs::create_dir(table.path().join(pid)).unwrap();
            std::fs::write(table.path().join(pid).join("stat"), stat).unwrap();
        }
        std::fs::write(table.path().join("uptime"), "1 1").unwrap();
        assert!(!lives(7), "dead");
        assert!(lives(8));
        assert!(!lives(9), "gone");
        assert!(super::group::somebody_lives(&table.path().join("none"), 7));
    }

    /// A script in a group of its own, once it says `up`.
    #[allow(clippy::unwrap_used)] // a test asserts by panicking.
    fn started(script: &str) -> (std::process::Child, i32) {
        use std::io::BufRead as _;
        use std::os::unix::process::CommandExt as _;
        let mut child = std::process::Command::new("sh")
            .args(["-c", script])
            .process_group(0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let out = child.stdout.take().unwrap();
        std::io::BufReader::new(out).read_line(&mut line).unwrap();
        assert_eq!(line, "up\n");
        let leader = i32::try_from(child.id()).unwrap();
        (child, leader)
    }

    #[test]
    fn a_group_gets_the_signal_that_is_meant() {
        use std::os::unix::process::ExitStatusExt as _;
        for (wanted, number) in [(GroupSignal::Terminate, 15), (GroupSignal::Kill, 9)] {
            let (mut child, leader) = started("echo up; exec sleep 60");
            assert!(is_alive(leader));
            signal(leader, wanted).unwrap();
            assert_eq!(child.wait().unwrap().signal(), Some(number));
            assert!(!is_alive(leader));
            assert!(signal(leader, wanted).is_err(), "nobody to send it to");
        }
    }

    /// One kill does not reach a child that is being forked just then.
    #[tokio::test]
    async fn killing_the_rest_leaves_nobody() {
        for _ in 0..10 {
            let (mut child, leader) = started(&forking());
            let reaped = std::thread::spawn(move || child.wait());
            kill_the_rest(leader).await;
            assert!(!is_alive(leader));
            assert!(!reaped.join().unwrap().unwrap().success());
        }
    }

    /// Stops when nobody is left, and not when its time is up.
    #[tokio::test]
    async fn an_empty_group_is_not_waited_for() {
        let (mut child, leader) = started("echo up");
        child.wait().unwrap();
        let before = std::time::Instant::now();
        kill_the_rest(leader).await;
        assert!(before.elapsed() < KILLED_GRACE / 2);
    }
}
