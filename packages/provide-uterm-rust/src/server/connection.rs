// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The socket of a connection, which a handler may ask whether the client is
//! still sending. hyper does not look while a request is handled: it goes on
//! for a client that closed its sending side, which may be waiting for the
//! answer or may be gone.

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll};

use futures_util::FutureExt as _;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// A socket that others may look at.
pub(super) struct Watched(Arc<Mutex<TcpStream>>);

/// The sending side of the client a request came from.
#[derive(Clone)]
pub(super) struct Sender(Weak<Mutex<TcpStream>>);

fn lock(stream: &Mutex<TcpStream>) -> MutexGuard<'_, TcpStream> {
    // No poll of a socket leaves it half done.
    stream.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Watched {
    pub(super) fn new(stream: TcpStream) -> Self {
        Self(Arc::new(Mutex::new(stream)))
    }

    pub(super) fn sender(&self) -> Sender {
        Sender(Arc::downgrade(&self.0))
    }
}

impl Sender {
    /// Whether the client closed its sending side, or the connection is gone.
    pub(super) fn is_done(&self) -> bool {
        let Some(stream) = self.0.upgrade() else {
            return true;
        };
        // Unlike `poll_peek`, this takes no wake-up from whoever reads.
        let peeked = lock(&stream).peek(&mut [0]).now_or_never();
        matches!(peeked, Some(Ok(0) | Err(_)))
    }
}

impl AsyncRead for Watched {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut *lock(&self.0)).poll_read(cx, buf)
    }
}

impl AsyncWrite for Watched {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *lock(&self.0)).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *lock(&self.0)).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        lock(&self.0).is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *lock(&self.0)).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *lock(&self.0)).poll_shutdown(cx)
    }
}
