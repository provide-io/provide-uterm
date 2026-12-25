// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Unix socket `pam_uterm.so` notifies. Reference `pam_listener.py`.

use std::future::Future;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::pin::Pin;
use std::sync::Arc;

use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::captureframe::SocketMode;
use super::socketutil::{peer_credentials, stopped, SocketServer};
use super::{read_events, validate_socket_path, warn, PamEvent, PtyError, ValidationError};

/// Most senders connected at once. Each login holds one only for as long as
/// it takes to write a line.
pub const MAX_NOTIFY_CONNECTIONS: usize = 256;

/// Called with every event. Events on one connection are handled in order;
/// a handler that panics is logged and the connection goes on.
pub type PamEventHandler =
    Arc<dyn Fn(PamEvent) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A listener for PAM login notifications on an owner-only Unix socket.
#[derive(Debug)]
pub struct PamNotifyListener {
    path: String,
    allowed_uids: Option<Arc<[u32]>>,
    server: tokio::sync::Mutex<Option<SocketServer>>,
}

impl PamNotifyListener {
    /// A listener for `socket_path`, bound by [`Self::start`].
    ///
    /// `allowed_uids` limits who may connect; `None` leaves that to the
    /// socket's permissions. It is enforced on Linux only: elsewhere the
    /// peer's uid is unknown and the connection is allowed with a warning, as
    /// in the reference.
    ///
    /// # Errors
    ///
    /// When the path is relative or holds a NUL.
    pub fn new(socket_path: &str, allowed_uids: Option<Vec<u32>>) -> Result<Self, ValidationError> {
        validate_socket_path(socket_path)?;
        Ok(Self {
            path: socket_path.into(),
            allowed_uids: allowed_uids.map(Into::into),
            server: tokio::sync::Mutex::default(),
        })
    }

    /// The socket's path.
    #[must_use]
    pub fn socket_path(&self) -> &str {
        &self.path
    }

    /// Binds the socket and starts accepting, replacing a socket already at
    /// the path. It may be started again once stopped.
    ///
    /// # Errors
    ///
    /// When it is already started or the bind fails.
    pub async fn start(&self, handler: PamEventHandler) -> Result<(), PtyError> {
        let mut server = self.server.lock().await;
        if server.is_some() {
            return Err(PtyError::AlreadyStarted("PamNotifyListener"));
        }
        // Follows a symlink to tell a socket, but removes only the link.
        if std::fs::metadata(&self.path).is_ok_and(|meta| meta.file_type().is_socket()) {
            match std::fs::remove_file(&self.path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => {
                    return Err(PtyError::io("remove stale socket")(err));
                }
                _ => {}
            }
        }
        let allowed_uids = self.allowed_uids.clone();
        *server = Some(SocketServer::bind(
            &self.path,
            SocketMode::OwnerOnly,
            MAX_NOTIFY_CONNECTIONS,
            Arc::new(move |stream, stop| {
                Box::pin(serve(stream, stop, allowed_uids.clone(), handler.clone()))
            }),
        )?);
        Ok(())
    }

    /// Stops accepting, lets a running handler finish (within a bound), and
    /// removes the socket file. Does nothing when not started.
    ///
    /// # Errors
    ///
    /// When the socket file cannot be removed.
    pub async fn stop(&self) -> Result<(), PtyError> {
        let server = self.server.lock().await.take();
        match server {
            Some(server) => server.stop().await,
            None => Ok(()),
        }
    }
}

/// Whether a peer may send events, by its credentials when they are known.
/// On Linux not knowing them is a failure, and an allowlist refuses it.
pub(super) fn admit(peer_uid: Option<u32>, allowed: Option<&[u32]>) -> bool {
    let Some(uid) = peer_uid else {
        if cfg!(target_os = "linux") {
            warn("pam_notify peer credentials unreadable");
            return allowed.is_none();
        }
        warn("pam_notify peer auth unavailable on this platform; relying on socket permissions");
        return true;
    };
    let admitted = allowed.is_none_or(|allowed| allowed.contains(&uid));
    if !admitted {
        warn(&format!("pam_notify rejected connection euid={uid}"));
    }
    admitted
}

async fn serve(
    stream: UnixStream,
    mut stop: watch::Receiver<bool>,
    allowed: Option<Arc<[u32]>>,
    handler: PamEventHandler,
) {
    let peer_uid = peer_credentials(&stream).map(|(uid, _)| uid);
    if !admit(peer_uid, allowed.as_deref()) {
        return;
    }
    // The handler runs in a task of its own, so that its panic is contained
    // and stopping interrupts the reading but not the event being handled.
    let (events, mut incoming) = tokio::sync::mpsc::channel(1);
    let dispatch = async move {
        while let Some(event) = incoming.recv().await {
            let mut running = JoinSet::new();
            running.spawn(handler(event));
            if let Some(Err(_)) = running.join_next().await {
                warn("pam_notify_listener handler error");
            }
        }
    };
    let read = async move {
        let reading = read_events(BufReader::new(stream), |event| async {
            // The receiver outlives every sender.
            let _ = events.send(event).await;
        });
        tokio::select! {
            () = stopped(&mut stop) => {}
            () = reading => {}
        }
    };
    tokio::join!(read, dispatch);
}
