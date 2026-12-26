// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The loop behind `uterm share`: PTY output to the tunnel as data frames, and
//! what comes back on the same channel to the PTY.

use std::future::Future;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::timeout;

use super::client::{Client, ClientError, TunnelEnded};
use super::protocol::{decode_frame, CHANNEL_DATA};
use super::ptycapture::{PtyError, PtySource};
use super::unread::Unread;

/// Bytes read from the terminal at a time.
const CHUNK: usize = 4096;
/// Chunks that wait for the terminal before the tunnel has to.
const QUEUE: usize = 64;
/// How long the last output has to be sent once sharing is stopped: the server
/// may take nothing any more, and the program may not want to end.
const LAST_OUTPUT: Duration = Duration::from_secs(1);

/// Errors starting a share.
#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    /// The terminal could not be opened.
    #[error(transparent)]
    Pty(#[from] PtyError),
    /// A pump thread could not be started.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The tunnel failed.
    #[error(transparent)]
    Client(#[from] ClientError),
    /// The tunnel ended before the terminal did.
    #[error(transparent)]
    Lost(#[from] TunnelEnded),
}

fn pump_out(mut reader: Box<dyn Read + Send>, unread: &Unread) {
    let mut buf = [0u8; CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if !unread.add(buf.get(..n).unwrap_or_default()) {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // A PTY master reports the child's exit as an error on some hosts.
            Err(_) => break,
        }
    }
    unread.end();
}

fn pump_in(mut writer: Box<dyn Write + Send>, mut chunks: mpsc::Receiver<Vec<u8>>) {
    while let Some(chunk) = chunks.blocking_recv() {
        // A program that has ended takes nothing more, but its last output may
        // still be on its way: the reading of that says when it is over.
        let _ = writer.write_all(&chunk).and_then(|()| writer.flush());
    }
}

/// Pumps both ways until either side ends or `shutdown` completes. Then what is
/// shown last still has a second to be sent. The caller closes `source`.
///
/// # Errors
///
/// [`ShareError`] if the pumps cannot be started, and [`ShareError::Lost`] if it
/// was the tunnel that ended. A terminal that ends is a normal return.
pub async fn bridge_share(
    client: &Client,
    source: &dyn PtySource,
    shutdown: impl Future<Output = ()>,
) -> Result<(), ShareError> {
    let (reader, writer) = (source.reader()?, source.writer()?);
    let unread = Unread::new();
    let (in_tx, in_rx) = mpsc::channel(QUEUE);
    // Plain threads: a read on a terminal cannot be cancelled, and must not
    // hold up the runtime's shutdown.
    std::thread::Builder::new()
        .name("uterm-share-read".to_owned())
        .spawn({
            let unread = Arc::clone(&unread);
            move || pump_out(reader, &unread)
        })?;
    std::thread::Builder::new()
        .name("uterm-share-write".to_owned())
        .spawn(move || pump_in(writer, in_rx))?;

    let to_tunnel = async {
        while let Some(chunk) = unread.next().await {
            if client.send_data(&chunk, CHANNEL_DATA).await.is_err() {
                return true;
            }
        }
        // The server may already be gone.
        let _ = client.send_eof(CHANNEL_DATA).await;
        false
    };
    let from_tunnel = async {
        while let Ok(message) = client.recv_raw().await {
            if message.is_empty() {
                break;
            }
            // Only what somebody typed is for the terminal: no header, and
            // nothing of another channel, such as a control for HTTP.
            let Ok(frame) = decode_frame(&message) else {
                continue;
            };
            if frame.channel != CHANNEL_DATA || frame.payload.is_empty() {
                continue;
            }
            let taken = client.while_connected(in_tx.send(frame.payload)).await;
            if !matches!(taken, Some(Ok(()))) {
                break;
            }
        }
    };
    let is_stopped = async {
        tokio::select! {
            () = shutdown => {}
            () = unread.ended(), if source.is_typed_here() => {}
        }
    };
    let mut to_tunnel = std::pin::pin!(to_tunnel);
    let is_lost = tokio::select! {
        is_lost = &mut to_tunnel => is_lost,
        () = from_tunnel => true,
        () = is_stopped => {
            if source.is_typed_here() {
                unread.end();
            } else {
                source.hang_up();
            }
            let _ = timeout(LAST_OUTPUT, to_tunnel).await;
            false
        }
    };
    unread.close();
    if is_lost {
        return Err(client.ended().await.into());
    }
    Ok(())
}
