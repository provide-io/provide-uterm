// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A Unix socket bound with exact permissions, and the bounded accept loop
//! behind the capture socket and the PAM listener.

use std::future::Future;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{UnixListener, UnixSocket, UnixStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use super::captureframe::SocketMode;
use super::{lock, warn, PtyError, FORK};

/// How long a probe of a socket already at the path may take to be answered.
const PROBE_TIMEOUT: Duration = Duration::from_millis(100);
/// Pause after a failed `accept` (out of descriptors, say) before the next.
const ACCEPT_RETRY: Duration = Duration::from_millis(50);
/// How long connections get to finish what they are doing once stopped.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Pending connections the kernel holds for the accept loop.
const BACKLOG: u32 = 128;

/// Binds `path` so that nobody without `mode`'s permission can ever connect.
///
/// The mode is set between bind and listen: until it listens a socket refuses
/// every connection, whatever its permissions. The reference and Go bind under
/// a restrictive umask instead, but the umask is the process's: a directory
/// another thread makes at that moment cannot be entered, and a child forked
/// at that moment keeps it for life.
pub(super) fn bind_with_mode(path: &str, mode: SocketMode) -> io::Result<UnixListener> {
    let socket = {
        let _guard = lock(&FORK);
        UnixSocket::new_stream()?
    };
    socket.bind(path)?;
    let listening = std::fs::set_permissions(path, PermissionsExt::from_mode(mode.bits()))
        .and_then(|()| socket.listen(BACKLOG));
    if listening.is_err() {
        // That it failed matters more than what is left of it.
        let _ = std::fs::remove_file(path);
    }
    listening
}

/// Removes a socket left by a process that died without unbinding it. Only a
/// refused connection proves that: a socket something still listens on, or
/// that does not say, stays, and the bind fails on it. A symlink, file or
/// directory is somebody else's and stays too.
pub(super) async fn remove_stale_socket(path: &str) {
    let is_socket = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket());
    if !is_socket {
        return;
    }
    let probe = tokio::time::timeout(PROBE_TIMEOUT, UnixStream::connect(path)).await;
    if let Ok(Err(err)) = probe {
        if err.kind() == io::ErrorKind::ConnectionRefused {
            // If this fails the bind reports the path as taken.
            let _ = std::fs::remove_file(path);
        }
    }
}

type Served = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Serves one connection until it ends or the receiver says to stop.
pub(super) type Serve = Arc<dyn Fn(UnixStream, watch::Receiver<bool>) -> Served + Send + Sync>;

/// Resolves once the server is stopping, or gone.
pub(super) async fn stopped(stop: &mut watch::Receiver<bool>) {
    // An error means the sender was dropped, which is a stop as well.
    let _ = stop.wait_for(|stop| *stop).await;
}

/// A running accept loop and the socket file it owns. Dropping it cuts every
/// connection and removes the file.
#[derive(Debug)]
pub(super) struct SocketServer {
    path: PathBuf,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl SocketServer {
    pub(super) fn bind(
        path: &str,
        mode: SocketMode,
        max_connections: usize,
        serve: Serve,
    ) -> Result<Self, PtyError> {
        let listener = bind_with_mode(path, mode).map_err(PtyError::io("bind socket"))?;
        let (stop, stopping) = watch::channel(false);
        Ok(Self {
            path: path.into(),
            stop,
            task: Some(tokio::spawn(accept_loop(
                listener,
                serve,
                max_connections,
                stopping,
            ))),
        })
    }

    /// Stops accepting, waits for the connections to wind up, and removes the
    /// socket file.
    pub(super) async fn stop(mut self) -> Result<(), PtyError> {
        self.stop.send_replace(true);
        if let Some(task) = self.task.as_mut() {
            // The loop bounds its own wait; it ends early only by panicking.
            let _ = task.await;
        }
        self.task = None;
        remove(&self.path).map_err(PtyError::io("remove socket"))
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

impl Drop for SocketServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            // Nobody is left to tell.
            let _ = remove(&self.path);
        }
    }
}

async fn accept_loop(
    listener: UnixListener,
    serve: Serve,
    max_connections: usize,
    mut stop: watch::Receiver<bool>,
) {
    let mut connections = JoinSet::new();
    let connection_stop = stop.clone();
    loop {
        tokio::select! {
            biased;
            () = stopped(&mut stop) => break,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) if connections.len() < max_connections => {
                    connections.spawn(serve(stream, connection_stop.clone()));
                }
                Ok(_) => warn(&format!("pty socket over {max_connections} connections — refused")),
                Err(err) => {
                    warn(&format!("pty socket accept failed: {err}"));
                    tokio::time::sleep(ACCEPT_RETRY).await;
                }
            },
        }
    }
    drop(listener);
    let finished = async { while connections.join_next().await.is_some() {} };
    if tokio::time::timeout(STOP_TIMEOUT, finished).await.is_err() {
        connections.shutdown().await;
    }
}

/// The peer's uid and pid. `None` where the kernel does not vouch for them.
#[cfg(target_os = "linux")]
pub(super) fn peer_credentials(stream: &UnixStream) -> Option<(u32, Option<i32>)> {
    let credentials = stream.peer_cred().ok()?;
    let pid = credentials.pid().filter(|&pid| pid > 0);
    Some((credentials.uid(), pid))
}

/// `SO_PEERCRED` is Linux's; elsewhere the reference has no answer, warns,
/// and relies on the socket's permissions.
#[cfg(not(target_os = "linux"))]
pub(super) fn peer_credentials(_: &UnixStream) -> Option<(u32, Option<i32>)> {
    None
}
