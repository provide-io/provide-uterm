// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Child processes and the process groups they lead.

use std::io;
use std::process::ExitStatus;
use std::time::Duration;

use tokio::process::{Child, Command};
use tokio::sync::watch;

use super::BoxFuture;

/// How long group members that outlive a stopped leader get to finish their
/// own clean-up before they are killed.
const STRAGGLER_GRACE: Duration = Duration::from_millis(500);
const STRAGGLER_POLL: Duration = Duration::from_millis(20);
/// How long a group that was sent `SIGKILL` is watched until nobody is left.
const KILLED_GRACE: Duration = Duration::from_secs(10);

/// The process did not exit within the time given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("process did not exit within timeout")]
pub struct WaitTimeout;

/// A signal sent to a whole process group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupSignal {
    /// Ask it to exit (`SIGTERM`).
    Terminate,
    /// Kill it (`SIGKILL`).
    Kill,
}

/// A spawned worker. A trait so tests can script one.
pub trait ProcessHandle: Send + Sync {
    /// The process id.
    fn pid(&self) -> i32;
    /// The exit code once the process has exited; `-1` if a signal ended it.
    fn poll(&self) -> Option<i32>;
    /// Waits for the process to exit.
    fn wait_exit(&self, timeout: Duration) -> BoxFuture<'_, Result<(), WaitTimeout>>;
    /// Signals the process group.
    ///
    /// # Errors
    ///
    /// When the process has exited or the system refuses the signal.
    fn signal_group(&self, signal: GroupSignal) -> io::Result<()>;
    /// Ends whatever is left of the group after its leader was stopped.
    fn finish_group(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }
}

/// A real child process leading its own group. Dropping it kills the group,
/// unless the leader has exited: its number may be another group's by then.
#[derive(Debug)]
pub struct ManagedProcess {
    pid: i32,
    exit: watch::Receiver<Option<i32>>,
}

impl ManagedProcess {
    /// Starts `command` as the leader of a new process group and reaps it in
    /// the background. Must be called within a Tokio runtime.
    ///
    /// # Errors
    ///
    /// When the process cannot be started.
    pub fn spawn(mut command: Command) -> io::Result<Self> {
        #[cfg(unix)]
        command.process_group(0);
        // Covers the runtime shutting down under the reaper.
        command.kill_on_drop(true);
        let child = command.spawn()?;
        let pid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .ok_or_else(|| io::Error::other("child has no process id"))?;
        let (sender, exit) = watch::channel(None);
        tokio::spawn(reap(pid, child, sender));
        Ok(Self { pid, exit })
    }
}

async fn reap(pid: i32, mut child: Child, exit: watch::Sender<Option<i32>>) {
    let status = child.wait().await;
    let code = status.as_ref().ok().and_then(ExitStatus::code);
    if exit.send(Some(code.unwrap_or(-1))).is_err() {
        // The handle was dropped first, which killed the group.
        kill_the_rest(pid).await;
    }
}

/// Kills a group until nobody is left in it. A signal reaches the processes a
/// group has at one moment. The child of one that is forking just then is not
/// among them, and lives on when its parent dies (seen on macOS: the kernel
/// completes the fork). While it does, the group's number is not given away.
async fn kill_the_rest(leader: i32) {
    let deadline = tokio::time::Instant::now() + KILLED_GRACE;
    while group::signal(leader, GroupSignal::Kill).is_ok() && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(STRAGGLER_POLL).await;
    }
}

impl ProcessHandle for ManagedProcess {
    fn pid(&self) -> i32 {
        self.pid
    }

    fn poll(&self) -> Option<i32> {
        *self.exit.borrow()
    }

    fn wait_exit(&self, timeout: Duration) -> BoxFuture<'_, Result<(), WaitTimeout>> {
        let mut exit = self.exit.clone();
        Box::pin(async move {
            // An error means the reaper is gone, and the child with it.
            let exited = exit.wait_for(Option::is_some);
            tokio::time::timeout(timeout, exited)
                .await
                .map(|_| ())
                .map_err(|_| WaitTimeout)
        })
    }

    fn signal_group(&self, signal: GroupSignal) -> io::Result<()> {
        // Once reaped, the pid may belong to someone else.
        if self.poll().is_some() {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        group::signal(self.pid, signal)
    }

    fn finish_group(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let deadline = tokio::time::Instant::now() + STRAGGLER_GRACE;
            while group::is_alive(self.pid) {
                if tokio::time::Instant::now() >= deadline {
                    kill_the_rest(self.pid).await;
                    return;
                }
                tokio::time::sleep(STRAGGLER_POLL).await;
            }
        })
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        // Fails when the process has exited, which is what was wanted. The
        // reaper sees to whoever this one misses.
        let _ = self.signal_group(GroupSignal::Kill);
    }
}

#[cfg(unix)]
mod group {
    use std::io;

    use nix::sys::signal::{killpg, Signal};
    use nix::unistd::{getpgrp, Pid};

    use super::GroupSignal;

    /// Refuses the groups that must never be signalled: `init`'s (`kill(-1)`
    /// reaches every process) and the manager's own.
    pub(super) fn signal(leader: i32, signal: GroupSignal) -> io::Result<()> {
        if leader <= 1 || leader == getpgrp().as_raw() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let signal = match signal {
            GroupSignal::Terminate => Signal::SIGTERM,
            GroupSignal::Kill => Signal::SIGKILL,
        };
        Ok(killpg(Pid::from_raw(leader), signal)?)
    }

    pub(super) fn is_alive(leader: i32) -> bool {
        leader > 1 && killpg(Pid::from_raw(leader), None).is_ok()
    }
}

/// Process groups are a Unix notion; elsewhere only `kill_on_drop` applies,
/// as in the Go port.
#[cfg(not(unix))]
mod group {
    use std::io;

    use super::GroupSignal;

    pub(super) fn signal(_: i32, _: GroupSignal) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub(super) fn is_alive(_: i32) -> bool {
        false
    }
}
