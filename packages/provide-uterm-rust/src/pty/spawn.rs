// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Running a command in a new PTY, optionally as another user, and ending it.
//!
//! `pty-process` supplies the one thing with no safe API elsewhere: the
//! `setsid` + `TIOCSCTTY` hook that runs between fork and exec.
//! (`portable-pty` has the hook too, but cannot set a uid or gid.)

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::os::fd::AsFd;
use std::time::Duration;

use pty_process::{Command, OwnedReadPty, OwnedWritePty, Pts, Size};
use rustix::process::{kill_process, Pid, Signal};
use rustix::termios::{tcgetattr, tcsetattr, LocalModes, OptionalActions};
use tokio::process::Child;
use tokio::sync::oneshot;

use super::{lock, warn, FarEnd, PtyError, ResolvedUser, TerminalSize, FORK};
use crate::processgroup::{self, GroupSignal};

/// How long a child sent SIGKILL gets to be reaped before `stop` returns. One
/// stuck in the kernel longer is reaped by the runtime when it does end.
const KILL_WAIT: Duration = Duration::from_secs(5);

pub(super) struct Spawn {
    pub(super) command: String,
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<OsString, OsString>,
    pub(super) user: Option<ResolvedUser>,
    pub(super) size: TerminalSize,
}

/// The parent's end of a terminal and the child on the other, which stays
/// open here too.
pub(super) struct Spawned {
    pub(super) reader: OwnedReadPty,
    pub(super) writer: OwnedWritePty,
    pub(super) child: Child,
    pub(super) far_end: FarEnd,
}

/// Starts the child with its stdio on a new terminal of its own session. The
/// arguments are passed as they are; no shell reads them.
///
/// With a user, the child runs as that user or not at all.
pub(super) async fn spawn(spawn: Spawn) -> Result<Spawned, PtyError> {
    let open = |err: pty_process::Error| PtyError::io("open pty")(io_error(err));
    let (pty, pts) = {
        let _guard = lock(&FORK);
        pty_process::open().map_err(open)?
    };
    pty.resize(Size::new(spawn.size.rows(), spawn.size.cols()))
        .map_err(open)?;
    // Before the child exists, so nothing it is sent can be echoed first.
    disable_echo(&pts).map_err(PtyError::io("disable echo"))?;
    let far_end = FarEnd::of(&pts).map_err(PtyError::io("open pty"))?;
    let command = Command::new(&spawn.command)
        .args(&spawn.args)
        .env_clear()
        .envs(&spawn.env)
        .kill_on_drop(true);
    let child = match spawn.user {
        None => fork(command, pts).map_err(|source| PtyError::Spawn {
            command: spawn.command,
            source,
        })?,
        Some(user) => spawn_as(command, pts, user, spawn.command).await?,
    };
    let (reader, writer) = pty.into_split();
    Ok(Spawned {
        reader,
        writer,
        child,
        far_end,
    })
}

fn fork(command: Command, pts: Pts) -> io::Result<Child> {
    let _guard = lock(&FORK);
    command.spawn(pts).map_err(io_error)
}

fn io_error(err: pty_process::Error) -> io::Error {
    match err {
        pty_process::Error::Io(err) => err,
        pty_process::Error::Rustix(err) => err.into(),
        other => io::Error::other(other.to_string()),
    }
}

/// Stops the terminal echoing what the server types; viewers echo their own.
pub(super) fn disable_echo<Fd: AsFd>(tty: Fd) -> io::Result<()> {
    let mut termios = tcgetattr(&tty)?;
    termios.local_modes.remove(LocalModes::ECHO);
    Ok(tcsetattr(&tty, OptionalActions::Now, &termios)?)
}

/// Spawns with the privileges of `user`: supplementary groups, then gid, then
/// uid, each of which the next would take the right to change away.
///
/// The standard library can set a child's uid and gid but not (on stable) its
/// groups; it empties them. Linux keeps credentials per thread and a child
/// inherits the forking thread's, so a thread that exists only for this takes
/// on the groups and gid, checks them, and gives up `CAP_SETGID` — which
/// also makes the standard library's attempt to empty the groups fail, as it
/// allows for. The uid is left to the child: a thread of this process running
/// as the user could be signalled by that user.
#[cfg(target_os = "linux")]
async fn spawn_as(
    command: Command,
    pts: Pts,
    user: ResolvedUser,
    path: String,
) -> Result<Child, PtyError> {
    let runtime = tokio::runtime::Handle::current();
    let (done, outcome) = oneshot::channel();
    std::thread::Builder::new()
        .name("uterm-pty-spawn".into())
        .spawn(move || {
            let _runtime = runtime.enter();
            let child = drop_groups(&user)
                .map_err(PtyError::PrivilegeDrop)
                .and_then(|()| {
                    fork(command.uid(user.uid), pts).map_err(|source| PtyError::Spawn {
                        command: path,
                        source,
                    })
                });
            // If nobody is waiting any more, dropping the child kills it.
            let _ = done.send(child);
        })
        .map_err(PtyError::io("start spawn thread"))?;
    outcome
        .await
        .map_err(|_| PtyError::io("start spawn thread")(io::ErrorKind::BrokenPipe.into()))?
}

/// Elsewhere credentials belong to the process, so the child gets the gid and
/// uid and no supplementary groups — less than Go gives it, never more.
#[cfg(not(target_os = "linux"))]
#[allow(clippy::unused_async)] // the Linux version awaits
async fn spawn_as(
    command: Command,
    pts: Pts,
    user: ResolvedUser,
    path: String,
) -> Result<Child, PtyError> {
    // Without root, setuid to one's own uid succeeds and drops nothing.
    if !rustix::process::geteuid().is_root() {
        return Err(PtyError::PrivilegeDrop(
            io::ErrorKind::PermissionDenied.into(),
        ));
    }
    fork(command.gid(user.gid).uid(user.uid), pts).map_err(|source| PtyError::Spawn {
        command: path,
        source,
    })
}

/// Gives the calling thread, and so its children, the groups of `user`.
#[cfg(target_os = "linux")]
fn drop_groups(user: &ResolvedUser) -> io::Result<()> {
    use rustix::process::{getegid, getgroups, Gid};
    use rustix::thread::{
        capabilities, clear_ambient_capability_set, set_capabilities, set_thread_groups,
        set_thread_res_gid, CapabilitySet,
    };

    let gid = Gid::from_raw(user.gid);
    let groups = supplementary_groups(user);
    set_thread_groups(&groups)?;
    set_thread_res_gid(gid, gid, gid)?;
    // A capability in the ambient or inheritable set would survive the exec.
    clear_ambient_capability_set()?;
    let mut held = capabilities(None)?;
    held.effective.remove(CapabilitySet::SETGID);
    held.permitted.remove(CapabilitySet::SETGID);
    held.inheritable = CapabilitySet::empty();
    set_capabilities(None, held)?;

    let mut wanted = groups;
    let mut actual = getgroups()?;
    wanted.sort_unstable_by_key(|gid| gid.as_raw());
    actual.sort_unstable_by_key(|gid| gid.as_raw());
    if getegid() != gid || actual != wanted {
        return Err(io::Error::other("the group change did not take effect"));
    }
    Ok(())
}

/// The groups `user` belongs to, primary first. None when they cannot be
/// found: the server's own groups are never left in place.
#[cfg(target_os = "linux")]
fn supplementary_groups(user: &ResolvedUser) -> Vec<rustix::process::Gid> {
    use nix::unistd::{getgrouplist, Gid, Uid, User};

    let found = || {
        let name = User::from_uid(Uid::from_raw(user.uid)).ok()??.name;
        getgrouplist(&std::ffi::CString::new(name).ok()?, Gid::from_raw(user.gid)).ok()
    };
    let mut groups: Vec<rustix::process::Gid> = Vec::new();
    for gid in found().unwrap_or_default() {
        let gid = rustix::process::Gid::from_raw(gid.as_raw());
        if !groups.contains(&gid) {
            groups.push(gid);
        }
    }
    groups
}

/// How to end a child: hold the terminal open until the hangup handler finishes.
pub(super) struct Stop {
    pub(super) terminal: Option<OwnedWritePty>,
    pub(super) grace: Duration,
}

/// Owns the child until it is reaped. On a stop request it gets a hangup and
/// a grace period to act on it before losing its terminal, then SIGKILL. If
/// the requester vanishes without asking, it is killed at once.
pub(super) async fn supervise(mut child: Child, far_end: FarEnd, stop: oneshot::Receiver<Stop>) {
    let stop = tokio::select! {
        _ = child.wait() => return far_end.let_go(),
        stop = stop => stop,
    };
    // While unreaped the child keeps its pid, so neither signal can stray.
    let pid = child
        .id()
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(Pid::from_raw);
    if let Ok(Stop { terminal, grace }) = stop {
        if let Some(pid) = pid {
            // Failing means it has already exited; the wait below reaps it.
            let _ = kill_process(pid, Signal::HUP);
        }
        // Closing the master now can interrupt the handler with another HUP.
        // The reader has stopped. Discard pending output periodically so a
        // final write cannot hold up exit on macOS.
        let wait = async {
            loop {
                tokio::select! {
                    result = child.wait() => return result,
                    () = tokio::time::sleep(Duration::from_millis(25)) => far_end.discard_unread(),
                }
            }
        };
        let exited = tokio::time::timeout(grace, wait).await;
        drop(terminal);
        if matches!(exited, Ok(Ok(_))) {
            return;
        }
    }
    let group = pid.map(Pid::as_raw_pid);
    if let Some(group) = group {
        // The child leads a session, so its process group is its own.
        let _ = processgroup::signal(group, GroupSignal::Kill);
    }
    let _ = child.start_kill();
    if tokio::time::timeout(KILL_WAIT, child.wait()).await.is_err() {
        warn("pty child outlived SIGKILL; leaving it to be reaped later");
    } else if let Some(group) = group {
        processgroup::kill_the_rest(group).await;
    }
}
