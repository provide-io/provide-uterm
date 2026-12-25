// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Unix socket a capture library or session supervisor writes to.
//! Reference `capture.CaptureSocket`.

use std::sync::Arc;

use super::captureframe::{CaptureFrame, CaptureQueue, SocketMode};
use super::socketutil::{peer_credentials, remove_stale_socket, stopped, SocketServer};
use super::{validate_socket_path, PtyError, ValidationError};

/// Most producers connected at once: a captured shell's every child is one.
pub const MAX_CAPTURE_CONNECTIONS: usize = 1024;

/// A server collecting [`CaptureFrame`]s. Dropping it closes the socket.
#[derive(Debug)]
pub struct CaptureSocket {
    path: String,
    mode: SocketMode,
    queue: Arc<CaptureQueue>,
    server: tokio::sync::Mutex<Option<SocketServer>>,
}

impl CaptureSocket {
    /// A socket at `path`, bound with `mode` by [`Self::start`].
    ///
    /// # Errors
    ///
    /// When the path is relative or holds a NUL.
    pub fn new(path: &str, mode: SocketMode) -> Result<Self, ValidationError> {
        validate_socket_path(path)?;
        Ok(Self {
            path: path.into(),
            mode,
            queue: Arc::default(),
            server: tokio::sync::Mutex::default(),
        })
    }

    /// The socket's path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The frames received and not yet read.
    #[must_use]
    pub fn queue(&self) -> &CaptureQueue {
        &self.queue
    }

    /// Binds the socket and starts accepting. A socket its last holder never
    /// unbound is replaced; one still in use, or any other file, is not.
    ///
    /// # Errors
    ///
    /// When it is already started or the bind fails.
    pub async fn start(&self) -> Result<(), PtyError> {
        let mut server = self.server.lock().await;
        if server.is_some() {
            return Err(PtyError::AlreadyStarted("CaptureSocket"));
        }
        remove_stale_socket(&self.path).await;
        let queue = Arc::clone(&self.queue);
        *server = Some(SocketServer::bind(
            &self.path,
            self.mode,
            MAX_CAPTURE_CONNECTIONS,
            Arc::new(move |stream, mut stop| {
                let queue = Arc::clone(&queue);
                Box::pin(async move {
                    let pid = peer_credentials(&stream).and_then(|(_, pid)| pid);
                    tokio::select! {
                        () = stopped(&mut stop) => {}
                        () = queue.ingest(stream, pid) => {}
                    }
                })
            }),
        )?);
        Ok(())
    }

    /// The next frame, waiting for one.
    pub async fn read_frame(&self) -> CaptureFrame {
        self.queue.pop().await
    }

    /// The next frame, if one is waiting.
    pub fn read_nowait(&self) -> Option<CaptureFrame> {
        self.queue.try_pop()
    }

    /// Closes the socket and every connection, and removes the socket file.
    /// Does nothing when not started.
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
