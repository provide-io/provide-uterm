// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The frames a connector emits and the capped text they show.

use std::time::{SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};
use serde_json::{json, Map, Value};

use super::ConfigError;

/// A worker-protocol frame, keyed as the reference's dicts are.
pub type Frame = Map<String, Value>;

/// Who may type into a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputMode {
    /// Every viewer.
    #[default]
    Open,
    /// The viewer holding the lease.
    Hijack,
}

impl InputMode {
    /// The mode's wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Hijack => "hijack",
        }
    }

    /// The mode with this wire name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "open" => Some(Self::Open),
            "hijack" => Some(Self::Hijack),
            _ => None,
        }
    }
}

/// A terminal size the kernel can hold: each side 1 to 65535.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    cols: u16,
    rows: u16,
}

impl TerminalSize {
    /// The size a connector has when its configuration names none.
    pub const DEFAULT: Self = Self { cols: 80, rows: 24 };

    /// # Errors
    ///
    /// [`ConfigError::OutOfRange`] when a side is not in 1..=65535.
    pub fn new(cols: i64, rows: i64) -> Result<Self, ConfigError> {
        Ok(Self {
            cols: side("cols", cols)?,
            rows: side("rows", rows)?,
        })
    }

    /// Width in columns.
    #[must_use]
    pub fn cols(self) -> u16 {
        self.cols
    }

    /// Height in rows.
    #[must_use]
    pub fn rows(self) -> u16 {
        self.rows
    }
}

fn side(key: &'static str, value: i64) -> Result<u16, ConfigError> {
    u16::try_from(value)
        .ok()
        .filter(|&v| v > 0)
        .ok_or(ConfigError::OutOfRange {
            key,
            min: 1,
            max: i64::from(u16::MAX),
        })
}

/// The newest `cap` characters of a stream.
#[derive(Debug)]
pub(super) struct TailBuffer {
    text: String,
    chars: usize,
    cap: usize,
}

impl TailBuffer {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            text: String::new(),
            chars: 0,
            cap,
        }
    }

    pub(super) fn push(&mut self, text: &str) {
        self.text.push_str(text);
        self.chars += text.chars().count();
        let Some(excess) = self.chars.checked_sub(self.cap).filter(|&n| n > 0) else {
            return;
        };
        if let Some((at, _)) = self.text.char_indices().nth(excess) {
            self.text.drain(..at);
            self.chars = self.cap;
        }
    }

    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.chars = 0;
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// Length in characters.
    pub(super) fn len(&self) -> usize {
        self.chars
    }
}

/// Seconds since the epoch, as Python's `time.time()`.
pub(super) fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// Lowercase hex MD5 of `text`: change detection, not a security boundary.
pub(super) fn md5_hex(text: &str) -> String {
    hex::encode(Md5::digest(text.as_bytes()))
}

/// A `snapshot` frame. The two connectors differ, as the reference's do, in
/// how they spell the cursor and an undetected prompt.
pub(super) fn snapshot(
    screen: &str,
    size: TerminalSize,
    cursor: &Value,
    prompt_detected: &Value,
) -> Frame {
    object(json!({
        "type": "snapshot",
        "screen": screen,
        "cursor": cursor,
        "cols": size.cols,
        "rows": size.rows,
        "screen_hash": md5_hex(screen),
        "cursor_at_end": true,
        "has_trailing_space": false,
        "prompt_detected": prompt_detected,
        "ts": now_ts(),
    }))
}

pub(super) fn worker_hello(input_mode: &str) -> Frame {
    object(json!({"type": "worker_hello", "input_mode": input_mode}))
}

pub(super) fn term(data: &str) -> Frame {
    object(json!({"type": "term", "data": data}))
}

fn object(value: Value) -> Frame {
    match value {
        Value::Object(map) => map,
        _ => Frame::new(),
    }
}

/// `true`/`false` as Python prints them in an analysis line.
pub(super) fn py_bool(value: bool) -> &'static str {
    if value {
        "True"
    } else {
        "False"
    }
}
