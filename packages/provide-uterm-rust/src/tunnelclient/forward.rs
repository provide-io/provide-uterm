// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The loop behind `uterm tunnel`: a local TCP port on the TCP channel of a
//! tunnel. The channel carries one stream and names no connection, so there is
//! one at a time and others wait for their turn. What arrives while there is none
//! is for one that has gone, and is not given to the next.

use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};

use super::client::{Client, TunnelEnded};
use super::protocol::{decode_frame, Frame, CHANNEL_TCP};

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
    /// The tunnel ended.
    #[error(transparent)]
    Lost(#[from] TunnelEnded),
}

/// Where the frames of the connection go whose turn it is.
type Turn = Mutex<Option<mpsc::Sender<Frame>>>;

fn set_turn(turn: &Turn, to: Option<mpsc::Sender<Frame>>) {
    *turn.lock().unwrap_or_else(PoisonError::into_inner) = to;
}

/// Hands on what comes through the tunnel, until that ends.
async fn hand_on(client: &Client, turn: &Turn) {
    while let Ok(message) = client.recv_raw().await {
        let frame = decode_frame(&message).ok();
        let Some(frame) = frame.filter(|frame| frame.channel == CHANNEL_TCP) else {
            continue;
        };
        let to = turn.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(to) = to {
            // It may be over meanwhile: then this was the last for it.
            if client.while_connected(to.send(frame)).await.is_none() {
                return;
            }
        }
    }
}

/// Relays one connection until the remote ends it, or the local side has ended
/// and the remote falls silent for `linger`.
async fn carry(
    stream: TcpStream,
    client: &Client,
    mut frames: mpsc::Receiver<Frame>,
    linger: Duration,
) {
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
                _ => break,
            }
        }
        // The tunnel may already be gone.
        let _ = client.send_eof(CHANNEL_TCP).await;
        let _ = ended.send(true);
        std::future::pending::<()>().await;
    };

    // Whether the local side takes no more.
    let downstream = async {
        loop {
            let done = *local_ended.borrow_and_update();
            let frame = tokio::select! {
                frame = frames.recv() => frame,
                _ = local_ended.changed(), if !done => continue,
                () = sleep(linger), if done => return false,
            };
            let Some(frame) = frame.filter(|frame| !frame.is_eof()) else {
                // It says no more either: the channel is the next one's.
                return false;
            };
            let write = local_write.write_all(&frame.payload);
            if !matches!(timeout(WRITE_TIMEOUT, write).await, Ok(Ok(()))) {
                return true;
            }
        }
    };

    let has_gone = tokio::select! {
        has_gone = downstream => has_gone,
        () = upstream => false,
    };
    if has_gone && !*ended.borrow() {
        let _ = client.send_eof(CHANNEL_TCP).await;
    }
}

/// Accepts connections on `listener` and relays each in turn until the tunnel
/// ends or `shutdown` completes. The remote may be silent for `linger` once the
/// local side has said its last.
///
/// # Errors
///
/// [`ForwardError::Lost`] once the tunnel has ended, or
/// [`ForwardError::Accept`] if the listener keeps failing.
pub async fn serve_forward(
    listener: TcpListener,
    client: &Client,
    linger: Duration,
    shutdown: impl Future<Output = ()>,
) -> Result<(), ForwardError> {
    let turn = Turn::default();
    let serve = async {
        let mut failures = 0;
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    failures = 0;
                    let (to, frames) = mpsc::channel(1);
                    set_turn(&turn, Some(to));
                    carry(stream, client, frames, linger).await;
                    set_turn(&turn, None);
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
        () = hand_on(client, &turn) => Err(client.ended().await.into()),
        () = shutdown => Ok(()),
    }
}
