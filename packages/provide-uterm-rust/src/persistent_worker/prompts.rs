// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Framing for local-only prompts. A literal separator is always doubled.
use super::{invalid, Display, Program, WorkerHandle};
use crate::overlay::{LocalOverlay, OverlayEvent};
use std::io;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};

pub(super) struct Pending {
    id: u32,
    answer: oneshot::Sender<Option<char>>,
}

pub(super) fn escape(data: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(data.len());
    for &b in data {
        encoded.push(b);
        if b == 29 {
            encoded.push(b);
        }
    }
    encoded
}

pub(super) fn paint(screen: &super::TerminalEmulator) -> String {
    let reset = concat!(
        "\x1b[2J\x1b[0m\x1b[?6l\x1b[r\x1b[4l\x1b[?7h\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l",
        "\x1b[?1004l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?2004l\x1b[H"
    );
    format!("{reset}{}", screen.ansi_screen().replace('\n', "\r\n"))
}
impl Display {
    pub(super) fn repaint(&self) -> Vec<u8> {
        escape(paint(&self.terminal).as_bytes())
    }
}

impl Program {
    pub(super) fn detach(&self) {
        let mut d = self.lock();
        d.prompt = None;
        if self.attached.swap(false, Ordering::AcqRel) {
            let _ = self.events.send(false);
        }
    }

    pub(super) fn answer(&self, id: u32, key: &[u8]) {
        let mut d = self.lock();
        if d.prompt.as_ref().is_none_or(|p| p.id != id) {
            return;
        }
        let result = std::str::from_utf8(key).ok().and_then(|text| {
            let mut overlay = LocalOverlay::new("?", 2).ok()?;
            match overlay.feed(key) {
                OverlayEvent::Key(c) if c.len_utf8() == text.len() => Some(c),
                _ => None,
            }
        });
        if let Some(p) = d.prompt.take() {
            let mut bytes = vec![29, b'E'];
            bytes.extend(id.to_be_bytes());
            bytes.extend(d.repaint());
            let _ = self.updates.send(bytes.into());
            let _ = p.answer.send(result);
        }
    }
}

struct Cancel<'a>(&'a Program, u32);
impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        self.0.answer(self.1, &[]);
    }
}

impl WorkerHandle {
    /// Future attachment transitions, with explicit lag reporting for slow subscribers.
    #[must_use]
    pub fn attachment_changes(&self) -> broadcast::Receiver<bool> {
        self.program.events.subscribe()
    }

    /// Prompt the interactive viewer, returning None on timeout, detach, or cancellation.
    ///
    /// # Errors
    /// An invalid label, timeout or concurrent request.
    pub async fn prompt(&self, label: &str, timeout: Duration) -> io::Result<Option<char>> {
        if timeout.is_zero() || timeout > Duration::from_secs(300) {
            return Err(invalid("invalid timeout"));
        }
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut d = self.program.lock();
            if !self.attached() {
                return Ok(None);
            }
            if d.prompt.is_some() {
                return Err(invalid("prompt in progress"));
            }
            let cols = u16::try_from(d.terminal.cols()).map_err(|_| invalid("width"))?;
            LocalOverlay::new(label, usize::from(cols)).map_err(|_| invalid("invalid label"))?;
            let len = u16::try_from(label.len()).map_err(|_| invalid("label too long"))?;
            d.serial = d.serial.wrapping_add(1);
            let id = d.serial;
            let mut request = vec![29, b'P'];
            request.extend(id.to_be_bytes());
            request.extend(cols.to_be_bytes());
            request.extend(len.to_be_bytes());
            request.extend(label.as_bytes());
            d.prompt = Some(Pending { id, answer: tx });
            let _ = self.program.updates.send(request.into());
            id
        };
        let _cancel = Cancel(&self.program, id);
        Ok(tokio::time::timeout(timeout, rx)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten())
    }
    /// Send arbitrary PTY bytes independently of the viewer.
    ///
    /// # Errors
    /// The worker stopped or the write exceeds 65536 bytes.
    pub async fn send_bytes(&self, data: &[u8]) -> io::Result<()> {
        if data.len() > 65536 || self.task.is_finished() || self.stop.is_cancelled() {
            return Err(invalid("invalid worker write"));
        }
        self.program
            .input
            .send(data.to_vec())
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }
}

/// Decode local output and answer one-key prompts without exposing keystrokes to the PTY.
#[derive(Default)]
pub struct Attachment {
    pending: Vec<u8>,
    prompt: Option<(u32, LocalOverlay, bool)>,
}
impl Attachment {
    /// Decode a partial or complete socket read to terminal bytes.
    ///
    /// # Errors
    /// Invalid control header or prompt.
    pub fn display(&mut self, chunk: &[u8]) -> io::Result<Vec<u8>> {
        self.pending.extend(chunk);
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            let data = &self.pending[i..];
            if data[0] != 29 {
                out.push(data[0]);
                i += 1;
                continue;
            }
            let Some(&kind) = data.get(1) else { break };
            if kind == 29 {
                out.push(29);
                i += 2;
                continue;
            }
            if data.len() < 6 {
                break;
            }
            let id = u32::from_be_bytes([data[2], data[3], data[4], data[5]]);
            match kind {
                b'P' => {
                    if data.len() < 10 {
                        break;
                    }
                    let cols = usize::from(u16::from_be_bytes([data[6], data[7]]));
                    let len = usize::from(u16::from_be_bytes([data[8], data[9]]));
                    if self.prompt.is_some() || cols > 512 || len > 2048 {
                        return Err(invalid("bad prompt"));
                    }
                    let Some(text) = data.get(10..10 + len) else {
                        break;
                    };
                    let label = std::str::from_utf8(text).map_err(|_| invalid("invalid label"))?;
                    let overlay =
                        LocalOverlay::new(label, cols).map_err(|_| invalid("bad prompt"))?;
                    out.extend(overlay.draw().as_bytes());
                    self.prompt = Some((id, overlay, false));
                    i += 10 + len;
                }
                b'E' => {
                    if self.prompt.as_ref().is_some_and(|p| p.0 == id) {
                        out.extend(self.restore().as_bytes());
                    }
                    i += 6;
                }
                _ => return Err(invalid("invalid local frame")),
            }
        }
        self.pending.drain(..i);
        Ok(out)
    }
    /// Consume a keyboard read for a prompt. None means ordinary keyboard input.
    pub fn response(&mut self, keys: &[u8]) -> Option<Vec<u8>> {
        let (id, overlay, sent) = self.prompt.as_mut()?;
        if *sent {
            return Some(Vec::new());
        }
        let key = match overlay.feed(keys) {
            OverlayEvent::Pending => return Some(Vec::new()),
            OverlayEvent::Key(c) => c.to_string(),
            OverlayEvent::Cancelled => String::new(),
        };
        *sent = true;
        let mut reply = vec![29, b'K'];
        reply.extend(id.to_be_bytes());
        reply.push(u8::try_from(key.len()).unwrap_or_default());
        reply.extend(key.as_bytes());
        Some(reply)
    }
    /// Clear an interrupted overlay on disconnect.
    pub fn restore(&mut self) -> String {
        self.prompt
            .take()
            .map(|(_, mut overlay, _)| overlay.restore(""))
            .unwrap_or_default()
    }
}
