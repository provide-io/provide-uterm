// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The loop behind `uterm share`: PTY output to the tunnel as data frames,
//! inbound messages to the PTY as they are (the server sends input unframed).

use std::future::Future;
use std::io::{self, Read, Write};

use tokio::sync::mpsc;

use super::client::{Client, ClientError};
use super::protocol::CHANNEL_DATA;
use super::ptycapture::{PtyError, PtySource};

/// Chunks queued in each direction before the faster side waits.
const QUEUE: usize = 64;
/// Bytes read from the terminal at a time.
const CHUNK: usize = 4096;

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
}

fn pump_out(mut reader: Box<dyn Read + Send>, chunks: &mpsc::Sender<Vec<u8>>) {
    let mut buf = [0u8; CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = buf.get(..n).unwrap_or_default().to_vec();
                if chunks.blocking_send(chunk).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // A PTY master reports the child's exit as an error on some hosts.
            Err(_) => break,
        }
    }
}

fn pump_in(mut writer: Box<dyn Write + Send>, mut chunks: mpsc::Receiver<Vec<u8>>) {
    while let Some(chunk) = chunks.blocking_recv() {
        if writer
            .write_all(&chunk)
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
    }
}

/// Pumps both ways until either side ends or `shutdown` completes. The caller
/// closes `source`.
///
/// # Errors
///
/// [`ShareError`] if the pumps cannot be started. A tunnel or terminal that
/// ends is a normal return.
pub async fn bridge_share(
    client: &Client,
    source: &dyn PtySource,
    shutdown: impl Future<Output = ()>,
) -> Result<(), ShareError> {
    let (reader, writer) = (source.reader()?, source.writer()?);
    let (out_tx, mut out_rx) = mpsc::channel(QUEUE);
    let (in_tx, in_rx) = mpsc::channel(QUEUE);
    // Plain threads: a read on a terminal cannot be cancelled, and must not
    // hold up the runtime's shutdown.
    std::thread::Builder::new()
        .name("uterm-share-read".to_owned())
        .spawn(move || pump_out(reader, &out_tx))?;
    std::thread::Builder::new()
        .name("uterm-share-write".to_owned())
        .spawn(move || pump_in(writer, in_rx))?;

    let to_tunnel = async {
        while let Some(chunk) = out_rx.recv().await {
            if client.send_data(&chunk, CHANNEL_DATA).await.is_err() {
                return;
            }
        }
        // The server may already be gone.
        let _ = client.send_eof(CHANNEL_DATA).await;
    };
    let from_tunnel = async {
        while let Ok(data) = client.recv_raw().await {
            if data.is_empty() || in_tx.send(data).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        () = to_tunnel => {}
        () = from_tunnel => {}
        () = shutdown => {
            let _ = client.send_eof(CHANNEL_DATA).await;
        }
    }
    Ok(())
}
