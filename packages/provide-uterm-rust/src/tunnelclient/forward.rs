// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The loop behind `uterm tunnel`: one local TCP connection at a time, relayed
//! on the TCP channel (a single stream, as in the reference).

use std::future::Future;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use super::client::Client;
use super::protocol::CHANNEL_TCP;

/// How long after the local side ends its stream the remote may stay silent
/// before the connection is closed.
pub const FORWARD_LINGER: Duration = Duration::from_secs(5);
/// Bound on one write to the local connection.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Accept failures in a row that end the listener.
const MAX_ACCEPT_ERRORS: u32 = 100;

/// Errors from the TCP forwarder.
#[derive(Debug, thiserror::Error)]
pub enum ForwardError {
    /// The listener keeps failing.
    #[error("cannot accept connections: {0}")]
    Accept(#[from] std::io::Error),
}

/// Relays one connection until the remote ends it, or the local side has ended
/// and the remote falls silent for `linger`.
pub async fn forward_connection(stream: TcpStream, client: &Client, linger: Duration) {
    let (mut local_read, mut local_write) = stream.into_split();
    let (ended, mut local_ended) = watch::channel(false);

    let upstream = async {
        let mut buf = [0u8; 4096];
        loop {
            match local_read.read(&mut buf).await {
                Ok(n) if n > 0 => {
                    let chunk = buf.get(..n).unwrap_or_default();
                    if client.send_data(chunk, CHANNEL_TCP).await.is_err() {
                        break;
                    }
                }
                _ => {
                    // The tunnel may already be gone.
                    let _ = client.send_eof(CHANNEL_TCP).await;
                    break;
                }
            }
        }
        let _ = ended.send(true);
        std::future::pending::<()>().await;
    };

    let downstream = async {
        loop {
            let done = *local_ended.borrow_and_update();
            let frame = tokio::select! {
                frame = client.recv() => frame,
                _ = local_ended.changed(), if !done => continue,
                () = sleep(linger), if done => return,
            };
            let Ok(frame) = frame else { return };
            if frame.channel != CHANNEL_TCP {
                continue;
            }
            if frame.is_eof() {
                return;
            }
            let write = local_write.write_all(&frame.payload);
            if !matches!(timeout(WRITE_TIMEOUT, write).await, Ok(Ok(()))) {
                return;
            }
        }
    };

    tokio::select! {
        () = downstream => {}
        () = upstream => {}
    }
}

/// Accepts connections on `listener` and relays each in turn until
/// `shutdown` completes.
///
/// # Errors
///
/// [`ForwardError::Accept`] if the listener keeps failing.
pub async fn serve_forward(
    listener: TcpListener,
    client: &Client,
    shutdown: impl Future<Output = ()>,
) -> Result<(), ForwardError> {
    let serve = async {
        let mut failures = 0;
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    failures = 0;
                    forward_connection(stream, client, FORWARD_LINGER).await;
                }
                Err(e) => {
                    failures += 1;
                    if failures >= MAX_ACCEPT_ERRORS {
                        return Err(ForwardError::Accept(e));
                    }
                    sleep(Duration::from_millis(50)).await;
                }
            }
        }
    };
    tokio::select! {
        result = serve => result,
        () = shutdown => Ok(()),
    }
}
