// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Scripted streams and console byte builders.

use std::io::{self, Cursor};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tokio::io::AsyncWrite;

/// Records each write as one message; fails once `allowed` have succeeded.
#[derive(Clone)]
pub(super) struct Recorder {
    messages: Arc<Mutex<Vec<Vec<u8>>>>,
    allowed: usize,
}

impl Recorder {
    pub(super) fn new() -> Self {
        Self::failing_after(usize::MAX)
    }

    pub(super) fn failing_after(allowed: usize) -> Self {
        Self {
            messages: Arc::default(),
            allowed,
        }
    }

    pub(super) fn messages(&self) -> Vec<Vec<u8>> {
        self.messages.lock().unwrap().clone()
    }
}

impl AsyncWrite for Recorder {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut messages = self.messages.lock().unwrap();
        if messages.len() >= self.allowed {
            return Poll::Ready(Err(io::Error::other("write refused")));
        }
        messages.push(buf.to_vec());
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A connection that plays `script`, then ends.
pub(super) fn scripted(
    script: Vec<u8>,
    writer: Recorder,
) -> tokio::io::Join<Cursor<Vec<u8>>, Recorder> {
    tokio::io::join(Cursor::new(script), writer)
}

pub(super) fn server_init(width: u16, height: u16, name: &[u8]) -> Vec<u8> {
    let mut out = [width.to_be_bytes(), height.to_be_bytes()].concat();
    out.extend([0; 16]);
    out.extend(u32::try_from(name.len()).unwrap().to_be_bytes());
    out.extend(name);
    out
}

/// Everything a 3.8 server says up to and including `ServerInit`.
pub(super) fn handshake(width: u16, height: u16) -> Vec<u8> {
    let mut out = b"RFB 003.008\n\x01\x01\0\0\0\0".to_vec();
    out.extend(server_init(width, height, b""));
    out
}

pub(super) fn update_header(rects: u16) -> Vec<u8> {
    [vec![0, 0], rects.to_be_bytes().to_vec()].concat()
}

pub(super) fn rect([x, y, w, h]: [u16; 4], encoding: i32) -> Vec<u8> {
    let mut out: Vec<u8> = [x, y, w, h].iter().flat_map(|v| v.to_be_bytes()).collect();
    out.extend(encoding.to_be_bytes());
    out
}

/// An update carrying one raw rectangle.
pub(super) fn raw_update(at: [u16; 4], pixels: &[u8]) -> Vec<u8> {
    [update_header(1), rect(at, 0), pixels.to_vec()].concat()
}
