// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bounded reads and writes on an RFB byte stream.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use super::error::{Step, VncError};
use super::rfb::{SERVER_BELL, SERVER_COLOUR_MAP, SERVER_CUT_TEXT};
use super::MAX_CUT_TEXT;

/// How long a peer may go quiet in the middle of a message. Between messages
/// it may be quiet forever: an idle screen sends nothing.
pub(super) const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one message may take to be accepted by the peer.
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Most memory committed ahead of the bytes that fill it.
const CHUNK: usize = 65_536;

/// The reading half of a session.
pub(super) struct Wire<R>(pub(super) R);

impl<R: AsyncRead + Unpin> Wire<R> {
    /// Fill `buf`, allowing [`STALL_TIMEOUT`] between arrivals.
    async fn fill(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut rest = buf;
        while !rest.is_empty() {
            let n = timeout(STALL_TIMEOUT, self.0.read(rest))
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            rest = rest.get_mut(n..).unwrap_or_default();
        }
        Ok(())
    }

    /// The first byte of the next message, or `None` when the peer hung up
    /// between messages. Waits as long as it takes.
    pub(super) async fn next_message(&mut self) -> io::Result<Option<u8>> {
        let mut byte = [0];
        Ok((self.0.read(&mut byte).await? > 0).then_some(byte[0]))
    }

    /// Exactly `N` bytes.
    pub(super) async fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut buf = [0; N];
        self.fill(&mut buf).await?;
        Ok(buf)
    }

    /// Exactly `len` bytes. Memory grows with what actually arrives, so a
    /// peer cannot claim a large payload and have it paid for up front.
    pub(super) async fn bytes(&mut self, len: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < len {
            let start = out.len();
            out.resize(len.min(start.saturating_add(CHUNK)), 0);
            self.fill(out.get_mut(start..).unwrap_or_default()).await?;
        }
        Ok(out)
    }

    /// Discard exactly `len` bytes.
    pub(super) async fn skip(&mut self, len: u32) -> io::Result<()> {
        let mut scratch = vec![0; CHUNK.min(len as usize)];
        let mut left = len as usize;
        while left > 0 {
            let n = left.min(scratch.len());
            self.fill(scratch.get_mut(..n).unwrap_or_default()).await?;
            left -= n;
        }
        Ok(())
    }
}

/// Consume a server message that draws nothing, whose type byte `kind` has
/// already been read.
pub(super) async fn skip_server_message<R: AsyncRead + Unpin>(
    wire: &mut Wire<R>,
    kind: u8,
) -> Result<(), VncError> {
    const STEP: &str = "rfb server message";
    match kind {
        SERVER_BELL => Ok(()),
        SERVER_COLOUR_MAP => {
            let [.., n0, n1]: [u8; 5] = wire.array().await.step(STEP)?;
            let entries = u32::from(u16::from_be_bytes([n0, n1]));
            wire.skip(entries * 6).await.step(STEP)
        }
        SERVER_CUT_TEXT => {
            let [_, _, _, len @ ..]: [u8; 7] = wire.array().await.step(STEP)?;
            let len = u32::from_be_bytes(len);
            if len > MAX_CUT_TEXT {
                return Err(VncError::CutTextTooLarge(len));
            }
            wire.skip(len).await.step(STEP)
        }
        other => Err(VncError::ServerMessage(other)),
    }
}

/// Write one whole message.
pub(super) async fn send<W>(
    writer: &mut W,
    message: &[u8],
    step: &'static str,
) -> Result<(), VncError>
where
    W: AsyncWrite + Unpin,
{
    timeout(WRITE_TIMEOUT, async {
        writer.write_all(message).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| VncError::Timeout(step))?
    .step(step)
}
