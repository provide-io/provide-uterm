// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What `uterm watch` knows: the exchanges seen, and what is selected.

use std::collections::VecDeque;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use clap::ValueEnum;
use serde_json::{Map, Value};

use super::watchview::human_size;
use crate::pycompat::loads;

/// Most exchanges kept; the oldest go first. The reference keeps them all.
pub(super) const MAX_EXCHANGES: usize = 5_000;
/// Most bytes of them kept.
pub(super) const MAX_RETAINED_BYTES: usize = 64 * 1024 * 1024;

/// The methods the filter steps through; the first is none.
const METHODS: [&str; 8] = [
    "", "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS",
];

/// How requests and their details are arranged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Layout {
    /// The details of the selected request with the requests.
    #[default]
    Horizontal,
    /// The same; the reference's Go port draws the two alike as well.
    Vertical,
    /// The details on their own, on Enter.
    Modal,
}

impl Layout {
    /// The name `--layout` takes.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
            Self::Modal => "modal",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Modal,
            Self::Modal => Self::Horizontal,
        }
    }
}

/// A key the view acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// `q` or Ctrl+C.
    Quit,
    /// `l`: the next layout.
    Layout,
    /// `f`: the next method filter.
    Filter,
    /// `k` or the up arrow.
    Up,
    /// `j` or the down arrow.
    Down,
    /// Enter: shows the details in the modal layout.
    Enter,
    /// Escape: hides them again.
    Escape,
}

/// The headers and body of a request or a response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    /// The headers, in the order they came.
    pub headers: Vec<(String, String)>,
    /// The body as base64, if it was sent along.
    pub body_b64: String,
    /// The body's length.
    pub body_size: usize,
    /// Whether the body was too long to be sent along.
    pub truncated: bool,
    /// Whether the body is not text.
    pub binary: bool,
}

impl Content {
    fn parse(frame: &Map<String, Value>) -> Self {
        let flag = |key| frame.get(key).and_then(Value::as_bool).unwrap_or(false);
        let headers = frame.get("headers").and_then(Value::as_object);
        Self {
            headers: headers.map_or_else(Vec::new, |headers| {
                let text = |value: &Value| value.as_str().map(str::to_owned);
                headers
                    .iter()
                    .filter_map(|(name, value)| Some((name.clone(), text(value)?)))
                    .collect()
            }),
            body_b64: string(frame, "body_b64"),
            body_size: usize::try_from(integer(frame, "body_size")).unwrap_or(0),
            truncated: flag("body_truncated"),
            binary: flag("body_binary"),
        }
    }

    /// The body as text, or what is known of one that is not here. Empty when
    /// there is none.
    #[must_use]
    pub fn body(&self) -> String {
        if !self.body_b64.is_empty() {
            return STANDARD.decode(&self.body_b64).map_or_else(
                |_| "(decode error)".to_owned(),
                |body| String::from_utf8_lossy(&body).into_owned(),
            );
        }
        let size = human_size(self.body_size);
        match (self.truncated, self.binary) {
            (true, _) => format!("(truncated, {size})"),
            (false, true) => format!("(binary, {size})"),
            (false, false) => String::new(),
        }
    }

    fn bytes(&self) -> usize {
        let headers = self.headers.iter().map(|(k, v)| k.len() + v.len());
        self.body_b64.len() + headers.sum::<usize>()
    }
}

/// The answer to a request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    /// The status code.
    pub status: i64,
    /// Its reason phrase.
    pub status_text: String,
    /// How long it took, in milliseconds.
    pub duration_ms: f64,
    /// Its headers and body.
    pub content: Content,
}

/// A request and, once there is one, its answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Exchange {
    /// The ID the answer names.
    pub id: String,
    /// The request's method.
    pub method: String,
    /// The request's path and query.
    pub url: String,
    /// The request's headers and body.
    pub request: Content,
    /// The answer.
    pub answer: Option<Answer>,
}

impl Exchange {
    fn bytes(&self) -> usize {
        let answer = self.answer.as_ref();
        let answer = answer.map_or(0, |a| a.status_text.len() + a.content.bytes());
        self.id.len() + self.method.len() + self.url.len() + self.request.bytes() + answer
    }
}

fn string(frame: &Map<String, Value>, key: &str) -> String {
    match frame.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn float(frame: &Map<String, Value>, key: &str) -> f64 {
    let value = frame.get(key).and_then(Value::as_f64);
    value.filter(|value| value.is_finite()).unwrap_or(0.0)
}

/// A number as Python's `int()` takes it: towards zero.
fn integer(frame: &Map<String, Value>, key: &str) -> i64 {
    let whole = frame.get(key).and_then(Value::as_i64);
    // Saturates, which is all a nonsensical number deserves.
    #[allow(clippy::cast_possible_truncation)]
    whole.unwrap_or_else(|| float(frame, key) as i64)
}

/// The state of the view.
#[derive(Debug, Clone)]
pub struct WatchModel {
    pub(super) tunnel_id: String,
    pub(super) exchanges: VecDeque<Exchange>,
    retained: usize,
    /// Requests seen, those no longer kept included.
    pub(super) requests: usize,
    pub(super) cursor: usize,
    pub(super) layout: Layout,
    pub(super) filter: &'static str,
    /// Connected, or why not when that is known.
    pub(super) connection: Result<(), String>,
    pub(super) show_detail: bool,
    pub(super) size: (u16, u16),
    pub(super) quitting: bool,
}

impl WatchModel {
    /// A view of a tunnel, on a terminal of 80 by 24 until it is resized.
    #[must_use]
    pub fn new(tunnel_id: impl Into<String>, layout: Layout) -> Self {
        Self {
            tunnel_id: tunnel_id.into(),
            exchanges: VecDeque::new(),
            retained: 0,
            requests: 0,
            cursor: 0,
            layout,
            filter: "",
            connection: Err(String::new()),
            show_detail: false,
            size: (80, 24),
            quitting: false,
        }
    }

    /// Whether the user asked to leave.
    #[must_use]
    pub fn quitting(&self) -> bool {
        self.quitting
    }

    /// The exchanges kept.
    pub fn exchanges(&self) -> impl Iterator<Item = &Exchange> {
        self.exchanges.iter()
    }

    /// Tells the terminal's size, in columns and rows.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.size = (cols, rows);
    }

    /// Tells whether the tunnel is connected, or why it is not.
    pub fn set_connection(&mut self, connection: Result<(), String>) {
        self.connection = connection;
    }

    fn passes(&self, exchange: &Exchange) -> bool {
        self.filter.is_empty() || exchange.method == self.filter
    }

    /// The exchanges the filter lets through.
    pub(super) fn filtered(&self) -> impl Iterator<Item = &Exchange> {
        self.exchanges.iter().filter(|e| self.passes(e))
    }

    /// The exchange under the cursor.
    #[must_use]
    pub fn selected(&self) -> Option<&Exchange> {
        self.filtered().nth(self.cursor)
    }

    /// Acts on a key.
    pub fn key(&mut self, key: Key) {
        match key {
            Key::Quit => self.quitting = true,
            Key::Layout => self.layout = self.layout.next(),
            Key::Filter => {
                let at = METHODS.iter().position(|m| *m == self.filter);
                let next = at.and_then(|at| METHODS.get(at + 1));
                self.filter = next.copied().unwrap_or_default();
                if self.cursor >= self.filtered().count() {
                    self.cursor = 0;
                }
            }
            Key::Up => self.cursor = self.cursor.saturating_sub(1),
            Key::Down => {
                if self.cursor + 1 < self.filtered().count() {
                    self.cursor += 1;
                }
            }
            Key::Enter => self.show_detail |= self.layout == Layout::Modal,
            Key::Escape => self.show_detail = false,
        }
    }

    /// Takes in a frame of the inspection channel. One that is neither a
    /// request nor the answer to one that is kept changes nothing.
    pub fn frame(&mut self, frame: &Map<String, Value>) {
        match frame.get("type").and_then(Value::as_str) {
            Some("http_req") => {
                let exchange = Exchange {
                    id: string(frame, "id"),
                    method: string(frame, "method"),
                    url: string(frame, "url"),
                    request: Content::parse(frame),
                    answer: None,
                };
                self.requests = self.requests.saturating_add(1);
                self.retained += exchange.bytes();
                self.exchanges.push_back(exchange);
            }
            Some("http_res") => {
                let id = string(frame, "id");
                let answer = Answer {
                    status: integer(frame, "status"),
                    status_text: string(frame, "status_text"),
                    duration_ms: float(frame, "duration_ms"),
                    content: Content::parse(frame),
                };
                let mut kept = self.exchanges.iter_mut().rev();
                if let Some(exchange) = kept.find(|e| e.id == id) {
                    let before = exchange.bytes();
                    exchange.answer = Some(answer);
                    self.retained = self.retained - before + exchange.bytes();
                }
            }
            _ => {}
        }
        self.forget_oldest();
    }

    fn forget_oldest(&mut self) {
        while self.exchanges.len() > MAX_EXCHANGES || self.retained > MAX_RETAINED_BYTES {
            let Some(oldest) = self.exchanges.pop_front() else {
                return;
            };
            self.retained -= oldest.bytes();
            // The cursor stays on the exchange it is on.
            if self.passes(&oldest) {
                self.cursor = self.cursor.saturating_sub(1);
            }
        }
    }
}

/// `DLE STX`, eight hex digits and `:`.
const HEADER_BYTES: usize = 11;

/// The frames of the HTTP inspection channel in one WebSocket message, which
/// carries them among terminal output. Only whole frames count.
#[must_use]
pub fn parse_http_frames(message: &str) -> Vec<Map<String, Value>> {
    let bytes = message.as_bytes();
    let mut frames = Vec::new();
    let mut at = 0;
    while let Some(found) = bytes
        .get(at..)
        .and_then(|b| b.iter().position(|b| *b == 0x10))
    {
        at += found;
        let Some(length) = bytes.get(at..at + HEADER_BYTES).and_then(payload_length) else {
            at += 1;
            continue;
        };
        let start = at + HEADER_BYTES;
        let end = start.saturating_add(length);
        // The length is in bytes. The reference counts characters, and loses
        // every frame after one that is not ASCII.
        let payload = message.get(start..end.min(bytes.len()));
        if let Some(Value::Object(frame)) = payload.and_then(|text| loads(text).ok()) {
            if frame.get("_channel").and_then(Value::as_str) == Some("http") {
                frames.push(frame);
            }
        }
        at = end;
    }
    frames
}

fn payload_length(header: &[u8]) -> Option<usize> {
    let [0x10, 0x02, digits @ .., b':'] = header else {
        return None;
    };
    digits.iter().try_fold(0usize, |length, digit| {
        let digit = char::from(*digit).to_digit(16)?;
        length
            .checked_mul(16)?
            .checked_add(usize::try_from(digit).ok()?)
    })
}

#[cfg(test)]
#[path = "watchmodel_tests.rs"]
mod tests;
