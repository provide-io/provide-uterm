// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session observed through a capture socket; no process is forked.
//! Reference `capture_connector.py`, in the Go port's division of labour: the
//! screen here is the raw output tail, and the connectors layer renders it
//! through an emulator.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::sync::watch;

use super::captureframe::{
    check_socket_mode, parse_geometry, parse_input_path, CaptureFrame, SocketMode, CHANNEL_CONNECT,
    CHANNEL_GEOMETRY, CHANNEL_INPUT, CHANNEL_STATS, CHANNEL_STDIN, CHANNEL_STDOUT,
};
use super::config::{check_keys, size as configured_size, take_required, take_string};
use super::frame::{py_bool, snapshot, term, worker_hello, TailBuffer};
use super::socketutil::stopped;
use super::{lock, warn, CaptureSocket, ConfigError, Frame, PtyError, TerminalSize};
use crate::pycompat::str_repr;
use crate::screen::{decode_utf8, Utf8Decoder};

const NAME: &str = "CaptureConnector";
const KEYS: &[&str] = &[
    "socket_path",
    "cols",
    "rows",
    "connect_timeout_s",
    "input_mode",
    "stdin_socket_path",
    "socket_mode",
];
/// Characters of output kept for the snapshot.
const BUFFER_CAP: usize = 65536;
/// Outbound connections remembered, and characters kept of each.
const CONNECT_LOG_CAP: usize = 100;
const CONNECT_TEXT_CAP: usize = 1024;
/// Characters kept of the capture library's own report.
const STATS_CAP: usize = 200;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECT_TIMEOUT_S: i64 = 3600;
/// Steps up the process tree before a producer is called a stranger.
const MAX_ANCESTRY: usize = 64;

/// The login pid in a capture session's id,
/// `pam-<user>-capture-<pid>-<tag>`. The last `-capture-` counts, so a user
/// may have a hyphen in the name and cannot smuggle in a pid of their own.
pub(super) fn login_pid(session_id: &str) -> Option<i32> {
    let (user, rest) = session_id.strip_prefix("pam-")?.rsplit_once("-capture-")?;
    let (pid, _tag) = rest.split_once('-')?;
    if user.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    pid.parse().ok().filter(|&pid| pid > 0)
}

/// The only keystroke-socket path a producer may announce for a capture
/// socket: the same path with `.sock` replaced by `.stdin.sock`.
pub(super) fn expected_stdin_path(capture_socket: &str) -> String {
    let stem = capture_socket
        .strip_suffix(".sock")
        .unwrap_or(capture_socket);
    format!("{stem}.stdin.sock")
}

/// Whether `pid` is `ancestor` or below it, by `/proc`. False where there is
/// no `/proc`.
pub(super) fn is_descendant_of(pid: i32, ancestor: i32) -> bool {
    let mut current = pid;
    for _ in 0..MAX_ANCESTRY {
        if current == ancestor {
            return true;
        }
        match parent_of(current) {
            Some(parent) if parent > 0 => current = parent,
            _ => return false,
        }
    }
    current == ancestor
}

fn parent_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let stat = String::from_utf8_lossy(&stat);
    // The command name is in parentheses and may hold anything, so the
    // fields are counted from the last one: state, then parent.
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(1)?.parse().ok()
}

fn truncated(data: &[u8], cap: usize) -> String {
    // A character is at most four bytes, so nothing past these is shown.
    let head = data.chunks(cap * 4).next().unwrap_or_default();
    decode_utf8(head).chars().take(cap).collect()
}

#[derive(Debug)]
struct State {
    connected: bool,
    /// As configured; a geometry frame changes only `size`.
    configured_size: TerminalSize,
    size: TerminalSize,
    /// The size changed by configuration, which viewers are yet to be told.
    is_resized: bool,
    buffer: TailBuffer,
    /// Output not yet sent to viewers.
    pending: String,
    /// One decoder for the session: the capture library sends each `write()`
    /// as its own frame, and a character may be split between two.
    decoder: Utf8Decoder,
    connect_log: VecDeque<String>,
    stdin_count: u64,
    stats: String,
    /// The keystroke socket the configuration names. It names one or none, and
    /// where it does no announcement may.
    configured_stdin_path: Option<String>,
    /// The one in use.
    stdin_path: Option<String>,
    /// Counts changes of `stdin_path`, so an old connection is not reused.
    stdin_epoch: u64,
}

#[derive(Debug)]
struct StdinWriter {
    stream: UnixStream,
    epoch: u64,
}

/// Observes a shell that an injected library, or its supervisor, captures.
/// `connector_type = "pty_capture"`.
#[derive(Debug)]
pub struct CaptureConnector {
    session_id: String,
    display_name: String,
    connect_timeout: Duration,
    capture: CaptureSocket,
    mode: SocketMode,
    state: Mutex<State>,
    writer: tokio::sync::Mutex<Option<StdinWriter>>,
    /// Set while stopped, so a keystroke in flight does not hold up `stop`.
    closed: watch::Sender<bool>,
    /// [`is_descendant_of`], replaceable so a test need not be a login.
    pub(super) is_descendant: fn(i32, i32) -> bool,
}

/// What a `connector_config` says.
struct Settings {
    socket_path: String,
    mode: SocketMode,
    stdin_path: Option<String>,
    size: TerminalSize,
    connect_timeout: Duration,
}

impl Settings {
    /// `size` is for a side the configuration does not name.
    fn read(mut config: Map<String, Value>, size: TerminalSize) -> Result<Self, PtyError> {
        check_keys(NAME, &config, KEYS)?;
        Ok(Self {
            socket_path: take_required(NAME, &mut config, "socket_path")?,
            mode: match config.get("socket_mode") {
                None => SocketMode::default(),
                Some(value) => check_socket_mode(value)?,
            },
            stdin_path: take_string(&mut config, "stdin_socket_path")?,
            size: configured_size(&config, size)?,
            connect_timeout: connect_timeout(&config)?,
        })
    }
}

impl CaptureConnector {
    /// Reads a `connector_config`.
    ///
    /// # Errors
    ///
    /// When a key is unknown or missing, or a value cannot be used.
    pub fn new(
        session_id: &str,
        display_name: &str,
        config: Map<String, Value>,
    ) -> Result<Self, PtyError> {
        let settings = Settings::read(config, TerminalSize::DEFAULT)?;
        Ok(Self {
            session_id: session_id.into(),
            display_name: display_name.into(),
            connect_timeout: settings.connect_timeout,
            capture: CaptureSocket::new(&settings.socket_path, settings.mode)?,
            mode: settings.mode,
            state: Mutex::new(State {
                connected: false,
                configured_size: settings.size,
                size: settings.size,
                is_resized: false,
                buffer: TailBuffer::new(BUFFER_CAP),
                pending: String::new(),
                decoder: Utf8Decoder::default(),
                connect_log: VecDeque::new(),
                stdin_count: 0,
                stats: String::new(),
                configured_stdin_path: settings.stdin_path.clone(),
                stdin_path: settings.stdin_path,
                stdin_epoch: 0,
            }),
            writer: tokio::sync::Mutex::default(),
            closed: watch::Sender::new(false),
            is_descendant: is_descendant_of,
        })
    }

    /// The name shown to viewers.
    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// Takes a changed `connector_config` while it runs, or answers `false` if
    /// only a restart can. Whoever creates the session of a login knows the
    /// capture socket and nothing more; the terminal's size and the keystroke
    /// socket come later, and apply in place. Another capture socket cannot:
    /// the program is writing to the one there is.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new), and nothing changes.
    pub fn reconfigure(&self, config: Map<String, Value>) -> Result<bool, PtyError> {
        let settings = Settings::read(config, self.size())?;
        if settings.socket_path != self.capture.path() || settings.mode != self.mode {
            return Ok(false);
        }
        let mut state = lock(&self.state);
        // Compared with what the last one said and not with the path in use,
        // which may be an announced one: that stays until one is configured.
        if settings.stdin_path != state.configured_stdin_path {
            state.configured_stdin_path.clone_from(&settings.stdin_path);
            self.type_into(&mut state, settings.stdin_path);
        }
        if settings.size != state.configured_size {
            state.configured_size = settings.size;
            state.is_resized |= settings.size != state.size;
            state.size = settings.size;
        }
        Ok(true)
    }

    /// Sends what is typed from now on to `path`.
    fn type_into(&self, state: &mut State, path: Option<String>) {
        state.stdin_path = path;
        state.stdin_epoch += 1;
        // If a keystroke is being written, the epoch closes this later.
        if let Ok(mut writer) = self.writer.try_lock() {
            *writer = None;
        }
    }

    /// The socket producers write to.
    #[must_use]
    pub fn capture_socket(&self) -> &CaptureSocket {
        &self.capture
    }

    /// Binds the capture socket.
    ///
    /// # Errors
    ///
    /// When it is already bound or cannot be.
    pub async fn start(&self) -> Result<(), PtyError> {
        self.capture.start().await?;
        self.closed.send_replace(false);
        lock(&self.state).connected = true;
        Ok(())
    }

    /// Closes the keystroke connection and the capture socket. Idempotent.
    ///
    /// # Errors
    ///
    /// When the socket file cannot be removed.
    pub async fn stop(&self) -> Result<(), PtyError> {
        lock(&self.state).connected = false;
        self.closed.send_replace(true);
        *self.writer.lock().await = None;
        self.capture.stop().await
    }

    /// Whether the capture socket is bound.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        lock(&self.state).connected
    }

    /// Takes everything captured since the last poll: a `term` frame with the
    /// new output, then a `snapshot` if the terminal's size changed, which is
    /// how viewers learn the size.
    pub fn poll_messages(&self) -> Vec<Frame> {
        let mut state = lock(&self.state);
        if !state.connected {
            return Vec::new();
        }
        let size = state.size;
        let mut wanted = size;
        let mut stdin_path = None;
        while let Some(frame) = self.capture.read_nowait() {
            match frame.channel {
                CHANNEL_STDOUT => state.ingest(&frame.data),
                CHANNEL_STDIN => state.stdin_count = state.stdin_count.saturating_add(1),
                CHANNEL_CONNECT => {
                    state
                        .connect_log
                        .push_back(truncated(&frame.data, CONNECT_TEXT_CAP));
                    if state.connect_log.len() > CONNECT_LOG_CAP {
                        state.connect_log.pop_front();
                    }
                }
                CHANNEL_STATS => state.stats = truncated(&frame.data, STATS_CAP),
                CHANNEL_GEOMETRY => wanted = parse_geometry(&frame.data).unwrap_or(wanted),
                CHANNEL_INPUT if state.configured_stdin_path.is_none() => {
                    stdin_path = self.announced(&frame).or(stdin_path);
                }
                _ => {}
            }
        }
        // Only the last size and the last announcement of a drain apply.
        state.size = wanted;
        if let Some(path) = stdin_path {
            self.type_into(&mut state, Some(path).filter(|path| !path.is_empty()));
        }
        let mut frames = Vec::new();
        if !state.pending.is_empty() {
            frames.push(term(&std::mem::take(&mut state.pending)));
        }
        if wanted != size || std::mem::take(&mut state.is_resized) {
            // After the output, which the snapshot already contains.
            frames.push(state.snapshot());
        }
        frames
    }

    /// The keystroke socket an input frame asks for, empty to withdraw it, or
    /// `None` when it is refused.
    ///
    /// The path must be the one the capture socket's own path implies, and the
    /// sender must be the login the session is for or one of its children:
    /// otherwise whoever can write to the socket could redirect what an
    /// operator types.
    fn announced(&self, frame: &CaptureFrame) -> Option<String> {
        let path = parse_input_path(&frame.data)?;
        if path.is_empty() {
            return Some(String::new());
        }
        let refuse = |reason: &str| {
            warn(&format!("capture_input_refused reason={reason}"));
            None
        };
        if path != expected_stdin_path(self.capture.path()) {
            return refuse("path");
        }
        let Some(peer) = frame.peer_pid else {
            return refuse("peer_unverifiable");
        };
        match login_pid(&self.session_id) {
            Some(login) if (self.is_descendant)(peer, login) => Some(path.into()),
            _ => refuse("peer_mismatch"),
        }
    }

    /// Forwards keystrokes to the keystroke socket, if there is one. A failure
    /// is retried once on a new connection; a peer that does not answer within
    /// the connect timeout loses the keystrokes.
    pub async fn handle_input(&self, data: &str) -> Vec<Frame> {
        let mut closed = self.closed.subscribe();
        tokio::select! {
            () = stopped(&mut closed) => {}
            () = self.forward_stdin(data.as_bytes()) => {}
        }
        Vec::new()
    }

    async fn forward_stdin(&self, data: &[u8]) {
        for _ in 0..2 {
            let mut writer = self.writer.lock().await;
            let (path, epoch) = {
                let state = lock(&self.state);
                let Some(path) = state.stdin_path.clone() else {
                    break;
                };
                (path, state.stdin_epoch)
            };
            let mut current = if let Some(current) = writer.take().filter(|w| w.epoch == epoch) {
                current
            } else {
                let connecting = UnixStream::connect(&path);
                match tokio::time::timeout(self.connect_timeout, connecting).await {
                    Ok(Ok(stream)) => StdinWriter { stream, epoch },
                    _ => break,
                }
            };
            let writing = current.stream.write_all(data);
            match tokio::time::timeout(self.connect_timeout, writing).await {
                Ok(Ok(())) => {
                    *writer = Some(current);
                    break;
                }
                Ok(Err(_)) => {}
                Err(_) => break,
            }
        }
    }

    /// Acts as a started connector without a socket on disk.
    #[cfg(test)]
    pub(super) fn attach(&self) {
        lock(&self.state).connected = true;
    }

    #[cfg(test)]
    pub(super) fn stdin_path(&self) -> Option<String> {
        lock(&self.state).stdin_path.clone()
    }

    #[cfg(test)]
    pub(super) fn counts(&self) -> (usize, usize) {
        let state = lock(&self.state);
        (state.buffer.len(), state.connect_log.len())
    }

    /// Puts `stream` where a live keystroke connection would be.
    #[cfg(test)]
    pub(super) async fn set_writer(&self, stream: UnixStream) {
        let epoch = lock(&self.state).stdin_epoch;
        *self.writer.lock().await = Some(StdinWriter { stream, epoch });
    }

    #[cfg(test)]
    pub(super) async fn has_writer(&self) -> bool {
        self.writer.lock().await.is_some()
    }

    /// Does nothing: there is no child to pause.
    pub fn handle_control(&self, _action: &str) -> Vec<Frame> {
        Vec::new()
    }

    /// The configured size, until a geometry frame says otherwise.
    #[must_use]
    pub fn size(&self) -> TerminalSize {
        lock(&self.state).size
    }

    /// Sets the size without a snapshot: for a session re-created at the size
    /// it had.
    pub fn set_size(&self, size: TerminalSize) {
        lock(&self.state).size = size;
    }

    /// The output tail as a `snapshot` frame.
    #[must_use]
    pub fn snapshot(&self) -> Frame {
        lock(&self.state).snapshot()
    }

    /// Announces the mode it is given. The hub applies the hello's mode, so a
    /// constant here would override the session's definition.
    pub fn set_mode(&self, mode: &str) -> Vec<Frame> {
        vec![worker_hello(mode)]
    }

    /// Empties the screen.
    pub fn clear(&self) -> Vec<Frame> {
        let mut state = lock(&self.state);
        state.buffer.clear();
        state.pending.clear();
        vec![term("")]
    }

    /// One line on what the connector has seen.
    #[must_use]
    pub fn analysis(&self) -> String {
        let state = lock(&self.state);
        let stats = match state.stats.as_str() {
            "" => "no report yet",
            stats => stats,
        };
        let mut line = format!(
            "CaptureConnector socket={} connected={} buffer_len={} stdin_keystrokes={} outbound_connections={} shim[{stats}]",
            str_repr(self.capture.path()),
            py_bool(state.connected),
            state.buffer.len(),
            state.stdin_count,
            state.connect_log.len(),
        );
        if let Some(recent) = state.connect_log.back() {
            // Writing to a String cannot fail.
            let _ = write!(line, " recent_connect={}", str_repr(recent));
        }
        line
    }
}

impl State {
    /// Capture sees output before the terminal driver turns a bare LF into
    /// CRLF, so that is done here.
    fn ingest(&mut self, data: &[u8]) {
        let text = self.decoder.decode(data);
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        self.buffer.push(&text);
        self.pending.push_str(&text);
    }

    /// `x`/`y` and a null prompt, as the snapshot frame contract has them.
    fn snapshot(&self) -> Frame {
        snapshot(
            self.buffer.text(),
            self.size,
            &json!({"x": 0, "y": 0}),
            &Value::Null,
        )
    }
}

fn connect_timeout(config: &Map<String, Value>) -> Result<Duration, ConfigError> {
    let key = "connect_timeout_s";
    let seconds = match config.get(key) {
        None | Some(Value::Null) => return Ok(DEFAULT_CONNECT_TIMEOUT),
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        Some(_) => None,
    };
    let seconds = seconds.ok_or_else(|| ConfigError::WrongType {
        key: key.into(),
        expected: "a number",
    })?;
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|timeout| {
            !timeout.is_zero() && timeout.as_secs() < MAX_CONNECT_TIMEOUT_S.unsigned_abs()
        })
        .ok_or(ConfigError::OutOfRange {
            key,
            min: 0,
            max: MAX_CONNECT_TIMEOUT_S,
        })
}
