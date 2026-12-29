// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The commands that play something: `render` and `cast`.

use serde_json::Value;

use super::context::{AnimatedResult, CommandOutput};
use super::dispatcher::error;
use super::download::Downloader;
use super::output::CLEAR_SCREEN;
use crate::pycompat::{loads, parse_float, str_repr, str_value, strip, words};
use crate::render::{
    image_to_ansi_frames, ColorMode, DEFAULT_COLS, DEFAULT_ROWS, MAX_RENDER_COLS, MAX_RENDER_ROWS,
};

/// The reference's speed for a recording.
pub const DEFAULT_CAST_FPS: f64 = 15.0;
/// The highest `--fps`.
pub const MAX_FPS: f64 = 1000.0;
/// The most frames a recording is cut into: 18 hours at the default speed.
pub const MAX_CAST_FRAMES: u32 = 1_000_000;

const RENDER_USAGE: &str =
    "usage: render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] [--loop] <url>";
const CAST_USAGE: &str = "usage: cast [--fps N] [--loop] <url>";

/// Why a recording cannot be played.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CastError {
    /// The speed is not in 0 (exclusive) to [`MAX_FPS`].
    #[error("fps must be above 0 and at most {MAX_FPS}")]
    InvalidFps,
    /// No line is other than blank.
    #[error("empty cast file")]
    Empty,
    /// The first line is not a JSON object.
    #[error("invalid cast header: {0}")]
    InvalidHeader(String),
    /// The header names a version other than 2, or none.
    #[error("unsupported asciicast version: {0}")]
    UnsupportedVersion(String),
    /// No line is an output event.
    #[error("no output events in cast file")]
    NoEvents,
    /// The events' output is all empty.
    #[error("cast file has no displayable output")]
    NoOutput,
    /// The recording is longer than [`MAX_CAST_FRAMES`].
    #[error("cast file is too long (more than {MAX_CAST_FRAMES} frames)")]
    TooLong,
}

/// `float(value)` of an event's time. One that is not finite is no time.
fn seconds(value: &Value) -> Option<f64> {
    let seconds = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => parse_float(text)?,
        Value::Bool(value) => f64::from(u8::from(*value)),
        _ => return None,
    };
    seconds.is_finite().then_some(seconds)
}

/// The time and text of an output event line; `None` for any other line.
fn output_event(line: &str) -> Option<(f64, String)> {
    let event = loads(line).ok()?;
    let [time, kind, data, ..] = event.as_array()?.as_slice() else {
        return None;
    };
    (kind == "o").then_some(())?;
    Some((seconds(time)?, str_value(data)))
}

/// The slot of `fps` per second that `time` falls in, saturating at the limit.
// The value is clamped into range before the cast.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn slot(time: f64, frame_duration: f64) -> u32 {
    (time / frame_duration).clamp(0.0, f64::from(MAX_CAST_FRAMES) + 1.0) as u32
}

/// Cuts an asciicast v2 recording into frames of equal duration, the first of
/// which clears the screen.
///
/// Lines after the header that are not output events are skipped. An event
/// out of order is played in the first or last frame at the latest.
///
/// # Errors
///
/// [`CastError`] when `fps` is out of range or there is nothing to play.
pub fn parse_cast(text: &str, fps: f64) -> Result<Vec<String>, CastError> {
    if !(fps > 0.0 && fps <= MAX_FPS) {
        return Err(CastError::InvalidFps);
    }
    let mut lines = text
        // Only at a newline: a line separator may stand in an event's text.
        .split('\n')
        .filter(|line| !strip(line).is_empty());
    let header = loads(lines.next().ok_or(CastError::Empty)?)
        .map_err(|error| CastError::InvalidHeader(error.to_string()))?;
    let header = header
        .as_object()
        .ok_or_else(|| CastError::InvalidHeader("header is not an object".to_owned()))?;
    let version = header.get("version").unwrap_or(&Value::Null);
    if version.as_f64() != Some(2.0) {
        return Err(CastError::UnsupportedVersion(str_value(version)));
    }

    let events: Vec<(f64, String)> = lines.filter_map(output_event).collect();
    let (last, _) = events.last().ok_or(CastError::NoEvents)?;
    let frame_duration = 1.0 / fps;
    let count = slot(last + frame_duration, frame_duration).max(1);
    if count > MAX_CAST_FRAMES {
        return Err(CastError::TooLong);
    }
    let mut slots = vec![String::new(); count as usize];
    for (time, data) in &events {
        let index = slot(*time, frame_duration).min(count - 1);
        if let Some(slot) = slots.get_mut(index as usize) {
            slot.push_str(data);
        }
    }

    let first = slots.iter().position(|slot| !slot.is_empty());
    let first = first.ok_or(CastError::NoOutput)?;
    // In place: the clearing frame takes the slot before the first output.
    slots.drain(..first);
    slots.insert(0, CLEAR_SCREEN.to_owned());
    Ok(slots)
}

/// The flags of both commands.
#[derive(Debug, PartialEq)]
struct Flags<'a> {
    mode: ColorMode,
    cols: i64,
    rows: i64,
    fps: Option<f64>,
    looped: bool,
    url: &'a str,
}

/// The value of `flag`, from 1 to `highest`; the error is the message.
fn whole_number(flag: &str, value: &str, highest: u32) -> Result<i64, String> {
    // `parse` would take a sign.
    let digits = Some(value).filter(|value| value.bytes().all(|b| b.is_ascii_digit()));
    let number = digits.and_then(|digits| digits.parse().ok());
    let number = number.filter(|number| (1..=highest).contains(number));
    number.map(i64::from).ok_or_else(|| invalid(flag, value))
}

/// The value of `flag`, above 0 and at most [`MAX_FPS`].
fn speed(flag: &str, value: &str) -> Result<f64, String> {
    // Nor a sign, an exponent or a name.
    let is_decimal = value.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let speed = value.parse().ok().filter(|_| is_decimal);
    let speed = speed.filter(|speed| (f64::MIN_POSITIVE..=MAX_FPS).contains(speed));
    speed.ok_or_else(|| invalid(flag, value))
}

fn invalid(flag: &str, value: &str) -> String {
    format!("invalid {flag} value: {value}")
}

/// Parses a command's flags; `sized` commands have a mode and a size too. The
/// error is the message to show. The last URL wins, and a flag that lacks its
/// value is unknown, as in the reference.
fn parse_flags(arg: &str, sized: bool) -> Result<Flags<'_>, String> {
    let mut flags = Flags {
        mode: ColorMode::default(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        fps: None,
        looped: false,
        url: "",
    };
    let mut tokens = words(arg).peekable();
    while let Some(token) = tokens.next() {
        let takes_value =
            token == "--fps" || (sized && matches!(token, "--mode" | "--cols" | "--rows"));
        if token == "--loop" {
            flags.looped = true;
        } else if !token.starts_with("--") {
            flags.url = token;
        } else if let Some(value) = tokens.next_if(|_| takes_value) {
            match token {
                "--mode" => {
                    flags.mode = value.parse().map_err(|_| {
                        let mode = str_repr(value);
                        format!("unknown mode {mode} (use truecolor, 256, or 16)")
                    })?;
                }
                "--cols" => flags.cols = whole_number(token, value, MAX_RENDER_COLS)?,
                "--rows" => flags.rows = whole_number(token, value, MAX_RENDER_ROWS)?,
                _ => flags.fps = Some(speed(token, value)?),
            }
        } else {
            return Err(format!("unknown flag: {token}"));
        }
    }
    if flags.url.is_empty() {
        return Err(if sized { RENDER_USAGE } else { CAST_USAGE }.to_owned());
    }
    Ok(flags)
}

/// Runs a CPU-bound conversion off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|_| Err("conversion failed".to_owned()))
}

async fn download(downloader: &Downloader, url: &str) -> Result<Vec<u8>, String> {
    let read = downloader.read(url).await;
    read.map_err(|error| format!("cannot fetch: {error}"))
}

fn finish(output: Result<CommandOutput, String>) -> CommandOutput {
    output.unwrap_or_else(|message| error(&message))
}

/// `render`: an image as ANSI art.
pub(super) async fn render(downloader: &Downloader, arg: &str) -> CommandOutput {
    let run = async {
        let flags = parse_flags(arg, true)?;
        let (mode, cols, rows) = (flags.mode, flags.cols, flags.rows);
        let data = download(downloader, flags.url).await?;
        let convert = move || {
            image_to_ansi_frames(&data, cols, rows, mode)
                .map_err(|error| format!("cannot decode image: {error}"))
        };
        let image = blocking(convert).await?;
        let fps = flags.fps.unwrap_or(image.fps.min(MAX_FPS));
        Ok(match image.frames.as_slice() {
            // Not worth playing.
            [first, rest @ ..] if rest.is_empty() || fps <= 0.0 => CommandOutput::text(first),
            _ => CommandOutput::Animated(AnimatedResult {
                frames: image.frames,
                fps,
                looped: flags.looped,
            }),
        })
    };
    finish(run.await)
}

/// `cast`: an asciicast v2 recording.
pub(super) async fn cast(downloader: &Downloader, arg: &str) -> CommandOutput {
    let run = async {
        let flags = parse_flags(arg, false)?;
        let fps = flags.fps.unwrap_or(DEFAULT_CAST_FPS);
        let data = download(downloader, flags.url).await?;
        let parse = move || {
            parse_cast(&String::from_utf8_lossy(&data), fps).map_err(|error| error.to_string())
        };
        Ok(CommandOutput::Animated(AnimatedResult {
            frames: blocking(parse).await?,
            fps,
            looped: flags.looped,
        }))
    };
    finish(run.await)
}
