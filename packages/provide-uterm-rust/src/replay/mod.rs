// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Rebuild and replay terminal sessions from JSONL logs. Port of
//! `provide.uterm.replay` (Go package `replay`).

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{Map, Value};

use crate::pycompat::loads_strict;
use thiserror::Error;

#[cfg(test)]
mod tests;

const CLEAR_SCREEN: &str = "\x1b[2J\x1b[H";
/// Longest log line accepted (the Go port's scanner limit).
pub const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;

/// Largest raw stream [`rebuild_raw_stream`] will assemble.
pub const MAX_RAW_STREAM_BYTES: usize = 256 * 1024 * 1024;

/// Longest pause between two frames, whatever the timestamps say.
pub const MAX_FRAME_DELAY: Duration = Duration::from_secs(60 * 60);

const STEP_PROMPT: &str = "-- next --";
const DEFAULT_EVENTS: [&str; 2] = ["read", "screen"];

/// A replay failure.
#[derive(Debug, Error)]
pub enum ReplayError {
    /// Reading the log or writing the output failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A line of a log being rebuilt is not JSON.
    #[error("log line {line} is not valid JSON: {source}")]
    Json {
        /// 1-based line number.
        line: usize,
        /// The parse failure.
        source: serde_json::Error,
    },
    /// A line parsed, but the record or its `data` is not an object.
    #[error("log line {line} is not a record")]
    NotARecord {
        /// 1-based line number.
        line: usize,
    },
    /// A line or the rebuilt stream is over its size cap.
    #[error("log line {line} exceeds the size limit")]
    TooLarge {
        /// 1-based line number.
        line: usize,
    },
    /// A read event carries bytes that are not base64.
    #[error("log line {line} has invalid raw_bytes_b64")]
    Base64 {
        /// 1-based line number.
        line: usize,
    },
}

/// The next line of at most [`MAX_LINE_BYTES`], or `None` at end of file.
fn read_line(reader: &mut impl BufRead, line: usize) -> Result<Option<String>, ReplayError> {
    let mut text = String::new();
    let read = reader.take(MAX_LINE_BYTES + 1).read_line(&mut text)?;
    if read as u64 > MAX_LINE_BYTES {
        return Err(ReplayError::TooLarge { line });
    }
    Ok((read > 0).then_some(text))
}

/// The non-blank lines of a log with their 1-based numbers.
fn log_lines(
    path: &Path,
) -> io::Result<impl Iterator<Item = Result<(usize, String), ReplayError>>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut number = 0;
    Ok(std::iter::from_fn(move || {
        number += 1;
        read_line(&mut reader, number)
            .transpose()
            .map(|r| r.map(|text| (number, text)))
    })
    .filter(|entry| !matches!(entry, Ok((_, text)) if text.trim().is_empty())))
}

fn object(value: &Value, line: usize) -> Result<&Map<String, Value>, ReplayError> {
    value.as_object().ok_or(ReplayError::NotARecord { line })
}

/// The record's `data` object; `None` when the record has none.
fn data(
    record: &Map<String, Value>,
    line: usize,
) -> Result<Option<&Map<String, Value>>, ReplayError> {
    record.get("data").map(|d| object(d, line)).transpose()
}

/// Concatenate the raw bytes of every `read` event in a log into `out_path`.
///
/// # Errors
/// [`ReplayError`] for an unreadable log, an unwritable output, or a line that
/// is not a record.
pub fn rebuild_raw_stream(
    log_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
) -> Result<(), ReplayError> {
    let mut out = Vec::new();
    for entry in log_lines(log_path.as_ref())? {
        let (line, text) = entry?;
        let value =
            loads_strict(text.as_bytes()).map_err(|source| ReplayError::Json { line, source })?;
        let record = object(&value, line)?;
        if record.get("event").and_then(Value::as_str) != Some("read") {
            continue;
        }
        let Some(raw) = data(record, line)?.and_then(|d| d.get("raw_bytes_b64")) else {
            continue;
        };
        match raw {
            Value::Null => {}
            Value::String(raw) => {
                let bytes = STANDARD
                    .decode(raw)
                    .map_err(|_| ReplayError::Base64 { line })?;
                if out.len().saturating_add(bytes.len()) > MAX_RAW_STREAM_BYTES {
                    return Err(ReplayError::TooLarge { line });
                }
                out.extend(bytes);
            }
            _ => return Err(ReplayError::Base64 { line }),
        }
    }
    std::fs::write(out_path, out)?;
    Ok(())
}

/// Step-mode wait, given the prompt text.
pub type PromptFn = dyn FnMut(&str) -> io::Result<()>;

/// Told the path and 1-based line number of a corrupt line.
pub type CorruptLineFn = dyn FnMut(&Path, usize);

/// Configuration of [`replay_log`].
pub struct ReplayOptions {
    /// Playback multiplier (1.0 is real time), clamped to 0.01..=100.
    pub speed: f64,
    /// Pause between frames until [`Self::prompt`] returns.
    pub step: bool,
    /// Event names to render; empty selects `read` and `screen`.
    pub events: Vec<String>,
    /// Waits for the operator in step mode. The default prints the prompt to
    /// stdout and reads a line from stdin.
    pub prompt: Box<PromptFn>,
    /// Inter-frame delay; injectable for tests.
    pub sleep: Box<dyn FnMut(Duration)>,
    /// Told the path and line number of each corrupt line skipped.
    pub on_corrupt_line: Box<CorruptLineFn>,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            speed: 1.0,
            step: false,
            events: Vec::new(),
            prompt: Box::new(|prompt| {
                let mut stdout = io::stdout();
                stdout.write_all(prompt.as_bytes())?;
                stdout.flush()?;
                io::stdin().read_line(&mut String::new())?;
                Ok(())
            }),
            sleep: Box::new(std::thread::sleep),
            on_corrupt_line: Box::new(warn_corrupt_line),
        }
    }
}

fn warn_corrupt_line(_path: &Path, line: usize) {
    provide_telemetry::get_logger(Some(module_path!())).warn_fields(
        "replay_log_corrupt_line",
        &std::collections::BTreeMap::from([("line".to_owned(), line.into())]),
    );
}

/// Replay a JSONL session log, writing each frame's screen to `out`.
///
/// # Errors
/// [`ReplayError`] for an unreadable log, a write or prompt failure, or a
/// wanted line that is not a record. Corrupt JSON is skipped with a warning.
pub fn replay_log(
    log_path: impl AsRef<Path>,
    out: &mut dyn Write,
    mut options: ReplayOptions,
) -> Result<(), ReplayError> {
    let log_path = log_path.as_ref();
    let speed = options.speed.clamp(0.01, 100.0);
    let mut last_ts: Option<f64> = None;
    for entry in log_lines(log_path)? {
        let (line, text) = entry?;
        let Ok(value) = loads_strict(text.as_bytes()) else {
            (options.on_corrupt_line)(log_path, line);
            continue;
        };
        let record = object(&value, line)?;
        let wanted = record
            .get("event")
            .and_then(Value::as_str)
            .is_some_and(|e| {
                if options.events.is_empty() {
                    DEFAULT_EVENTS.contains(&e)
                } else {
                    options.events.iter().any(|w| w == e)
                }
            });
        if !wanted {
            continue;
        }
        let Some(screen) = data(record, line)?
            .and_then(|d| d.get("screen"))
            .filter(|s| !s.is_null())
        else {
            continue;
        };
        let ts = record.get("ts").and_then(Value::as_f64);
        if let (Some(last), Some(ts), false) = (last_ts, ts, options.step) {
            let delta = (ts - last) / speed;
            if delta > 0.0 {
                let delay = Duration::try_from_secs_f64(delta).unwrap_or(MAX_FRAME_DELAY);
                (options.sleep)(delay.min(MAX_FRAME_DELAY));
            }
        }
        write!(out, "{CLEAR_SCREEN}{}", screen.as_str().unwrap_or_default())?;
        if options.step {
            out.flush()?;
            (options.prompt)(STEP_PROMPT)?;
        }
        last_ts = ts.or(last_ts);
    }
    out.flush()?;
    Ok(())
}
