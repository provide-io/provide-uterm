// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The capture wire format, `[1B channel][4B big-endian length][payload]`,
//! and the bounded queue its frames wait in. Reference `capture.py`.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Notify;

use super::{lock, warn, ConfigError, TerminalSize};

/// Output the captured program wrote.
pub const CHANNEL_STDOUT: u8 = 0x01;
/// Input the captured program read.
pub const CHANNEL_STDIN: u8 = 0x02;
/// An address the captured program connected to.
pub const CHANNEL_CONNECT: u8 = 0x03;
/// The capture library's own counters, as a `key=value` line.
pub const CHANNEL_STATS: u8 = 0x04;
/// The terminal's size, as big-endian `u16` columns then rows.
pub const CHANNEL_GEOMETRY: u8 = 0x05;
/// The producer's keystroke-socket path; empty withdraws it.
pub const CHANNEL_INPUT: u8 = 0x06;

/// Bytes before each payload.
pub const HEADER_SIZE: usize = 5;
/// Largest payload one frame may claim; past it the connection is dropped.
pub const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;
/// Most frames that wait to be read; past it the oldest go.
pub const QUEUE_MAX_SIZE: usize = 4096;
/// Most payload bytes that wait to be read. The reference bounds only the
/// count, which at the largest frame size is 64 GiB.
pub const MAX_QUEUE_BYTES: usize = 64 * 1024 * 1024;
/// Longest keystroke-socket path.
pub const INPUT_MAX_LEN: usize = 4096;

/// Largest side a geometry frame may ask for; the smallest is 1.
const GEOMETRY_MAX: u16 = 1000;
/// Bytes reserved for a payload before any of it has arrived, so a header
/// alone cannot make the reader allocate what it claims.
const INITIAL_PAYLOAD_CAPACITY: usize = 64 * 1024;

/// The size a geometry payload names, or `None` when it is malformed. The
/// frame's own length kept the stream in step, so the caller ignores it.
#[must_use]
pub fn parse_geometry(payload: &[u8]) -> Option<TerminalSize> {
    let &[c1, c0, r1, r0] = payload else {
        return None;
    };
    let cols = u16::from_be_bytes([c1, c0]);
    let rows = u16::from_be_bytes([r1, r0]);
    if cols > GEOMETRY_MAX || rows > GEOMETRY_MAX {
        return None;
    }
    TerminalSize::new(cols.into(), rows.into()).ok()
}

/// The keystroke-socket path an input payload names: `Some("")` withdraws it,
/// `None` is malformed. The path is not yet checked against the convention
/// that ties it to the capture socket.
#[must_use]
pub fn parse_input_path(payload: &[u8]) -> Option<&str> {
    if payload.len() > INPUT_MAX_LEN {
        return None;
    }
    std::str::from_utf8(payload)
        .ok()
        .filter(|path| path.is_empty() || path.starts_with('/'))
}

/// The permissions a capture socket may have. Connecting needs write
/// permission, so this is who may type into the captured terminal; no mode
/// opens it to every local user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SocketMode {
    /// `0o600`.
    #[default]
    OwnerOnly,
    /// `0o660`: the producers run as another user in a shared group.
    OwnerAndGroup,
}

impl SocketMode {
    /// The permission bits.
    #[must_use]
    pub fn bits(self) -> u32 {
        match self {
            Self::OwnerOnly => 0o600,
            Self::OwnerAndGroup => 0o660,
        }
    }
}

/// The socket mode a configuration value names.
///
/// # Errors
///
/// When it is not an integer, or not `0o600` or `0o660`.
pub fn check_socket_mode(value: &Value) -> Result<SocketMode, ConfigError> {
    let mode = value
        .as_number()
        .and_then(serde_json::Number::as_i64)
        .ok_or(ConfigError::SocketModeType)?;
    match mode {
        0o600 => Ok(SocketMode::OwnerOnly),
        0o660 => Ok(SocketMode::OwnerAndGroup),
        other => Err(ConfigError::SocketMode(other)),
    }
}

/// One frame from a producer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CaptureFrame {
    /// Which `CHANNEL_*`; an unknown one is ignored by readers.
    pub channel: u8,
    /// The payload.
    pub data: Vec<u8>,
    /// The producer's pid, where the platform vouches for it.
    pub peer_pid: Option<i32>,
}

#[derive(Debug, Default)]
struct Backlog {
    frames: VecDeque<CaptureFrame>,
    bytes: usize,
    dropped: u64,
}

/// Frames waiting to be read, oldest dropped first: a viewer behind the
/// producer wants the newest screen, not the stalest.
#[derive(Debug)]
pub struct CaptureQueue {
    backlog: Mutex<Backlog>,
    arrived: Notify,
    max_frames: usize,
    max_bytes: usize,
}

impl Default for CaptureQueue {
    fn default() -> Self {
        Self::with_limits(QUEUE_MAX_SIZE, MAX_QUEUE_BYTES)
    }
}

impl CaptureQueue {
    /// A queue holding at most `max_frames` frames (at least one) and
    /// `max_bytes` of payload; the newest frame is kept whatever its size.
    #[must_use]
    pub fn with_limits(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            backlog: Mutex::default(),
            arrived: Notify::new(),
            max_frames: max_frames.max(1),
            max_bytes,
        }
    }

    /// Adds a frame, dropping the oldest while either limit is exceeded.
    pub fn push(&self, frame: CaptureFrame) {
        let mut backlog = lock(&self.backlog);
        backlog.bytes += frame.data.len();
        backlog.frames.push_back(frame);
        let before = backlog.dropped;
        while backlog.frames.len() > self.max_frames
            || (backlog.bytes > self.max_bytes && backlog.frames.len() > 1)
        {
            if let Some(oldest) = backlog.frames.pop_front() {
                backlog.bytes -= oldest.data.len();
                backlog.dropped += 1;
            }
        }
        let dropped = backlog.dropped;
        drop(backlog);
        self.arrived.notify_one();
        // At each doubling, so a producer that floods the queue does not
        // flood the log as well.
        if before.checked_ilog2() != dropped.checked_ilog2() {
            warn(&format!(
                "capture_backpressure_drop_oldest dropped={dropped}"
            ));
        }
    }

    /// The oldest frame, if one is waiting.
    pub fn try_pop(&self) -> Option<CaptureFrame> {
        let mut backlog = lock(&self.backlog);
        let frame = backlog.frames.pop_front()?;
        backlog.bytes -= frame.data.len();
        Some(frame)
    }

    /// The oldest frame, waiting for one. Dropping the future loses nothing.
    pub async fn pop(&self) -> CaptureFrame {
        loop {
            if let Some(frame) = self.try_pop() {
                return frame;
            }
            self.arrived.notified().await;
        }
    }

    /// How many frames are waiting.
    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.backlog).frames.len()
    }

    /// Whether nothing is waiting.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Reads one producer's frames until it closes, breaks off mid-frame, or
    /// claims a payload over [`MAX_FRAME_BYTES`] — after which nothing more
    /// is read, because a stream that lies about a length has lost its place.
    pub async fn ingest<R: AsyncRead + Unpin>(&self, mut reader: R, peer_pid: Option<i32>) {
        let mut header = [0u8; HEADER_SIZE];
        while reader.read_exact(&mut header).await.is_ok() {
            let [channel, length @ ..] = header;
            let length = u32::from_be_bytes(length);
            if length > MAX_FRAME_BYTES {
                warn(&format!(
                    "capture_frame_too_large length={length} cap={MAX_FRAME_BYTES}"
                ));
                return;
            }
            let Ok(expected) = usize::try_from(length) else {
                return;
            };
            let mut data = Vec::with_capacity(expected.min(INITIAL_PAYLOAD_CAPACITY));
            let read = (&mut reader)
                .take(u64::from(length))
                .read_to_end(&mut data)
                .await;
            if read.is_err() || data.len() != expected {
                return;
            }
            self.push(CaptureFrame {
                channel,
                data,
                peer_pid,
            });
        }
    }
}
