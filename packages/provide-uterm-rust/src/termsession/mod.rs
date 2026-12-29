// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A transport and a terminal emulator joined into a session. Go package
//! `termsession`; reference `provide.uterm.transport_session`,
//! `telnet_session` and `ws_session`.
//!
//! A [`TransportSession`] reads its transport in the background, keeps the
//! emulated screen, counts its changes and shows what arrives to watchers.
//! The peer is untrusted: a malformed control frame costs the read it came in
//! and no more.

mod capture;
mod reader;
mod sessions;

#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::emulator::{EmulatorOptions, Encoding, InvalidSize, TerminalEmulator};
use crate::screen::encode_cp437;
use crate::session::{
    send_and_expect, BoxError, ExpectOptions, ExpectResult, ExpectSession, Session, SessionError,
    Snapshot, MAX_SEND_BYTES, MAX_TIMEOUT,
};
use crate::transports::{
    CloseInitiator, ConnectionTransport, TransportClose, TransportError, DEFAULT_COLS, DEFAULT_ROWS,
};

pub use capture::{OutputCapture, DEFAULT_CAPTURE_CHARS, MAX_CAPTURE_CHARS};
pub use sessions::{
    connect_telnet, connect_ws, new_telnet_session, new_ws_session, TelnetOptions, WsSessionOptions,
};

const LOGGER: &str = "uterm.termsession";

/// How [`TransportSession::send`] encodes text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SendEncoding {
    /// UTF-8.
    #[default]
    Utf8,
    /// CP437, with `?` for what it lacks: what a BBS expects.
    Cp437,
}

impl SendEncoding {
    fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Cp437 => encode_cp437(text),
        }
    }
}

/// What a watcher is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent<'a> {
    /// Output, colours intact, before the emulator has seen it.
    Output {
        /// The bytes off the wire.
        data: &'a [u8],
        /// The text they stand for in [`Options::receive_encoding`], as the
        /// emulator reads them. A character that is not complete yet comes
        /// with the next bytes.
        text: &'a str,
    },
    /// The screen was redrawn at a new size, without any bytes: a watcher
    /// that serves viewers repaints them.
    Resized {
        /// The new width.
        cols: u16,
        /// The new height.
        rows: u16,
    },
}

/// Sees what arrives. Called on the reader's task, so it must not block; one
/// that panics is skipped.
pub type WatchFn = Box<dyn Fn(WatchEvent<'_>) + Send + Sync>;
/// Sees each control frame, under the same terms as [`WatchFn`].
pub type ControlFrameFn = Box<dyn Fn(&Map<String, Value>) + Send + Sync>;
/// Opens the session's transport.
pub type ConnectHook =
    Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send>> + Send + Sync>;

/// Configuration of a [`TransportSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Screen width.
    pub cols: u16,
    /// Screen height.
    pub rows: u16,
    /// How [`TransportSession::send`] encodes text.
    pub send_encoding: SendEncoding,
    /// How the emulator decodes the wire.
    pub receive_encoding: Encoding,
    /// Takes DLE/STX control frames out of the output and hands them to the
    /// control-frame watchers. When off, the bytes are output like any other.
    pub control_frames: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            send_encoding: SendEncoding::default(),
            receive_encoding: Encoding::default(),
            control_frames: false,
        }
    }
}

struct Screen {
    emulator: TerminalEmulator,
    cols: u16,
    rows: u16,
}

#[derive(Default)]
struct Link {
    connected: bool,
    close: Option<TransportClose>,
}

/// What the reader's task shares with the session.
struct Shared {
    transport: Arc<dyn ConnectionTransport>,
    options: Options,
    screen: Mutex<Screen>,
    link: watch::Sender<Link>,
    /// Counts screen changes, and wakes whoever waits for one.
    changes: watch::Sender<u64>,
    watchers: Mutex<Vec<Arc<WatchFn>>>,
    control_watchers: Mutex<Vec<Arc<ControlFrameFn>>>,
    captures: Mutex<capture::Captures>,
}

/// The background reader, which ends with its owner.
struct Reader(JoinHandle<()>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A terminal session over any [`ConnectionTransport`].
pub struct TransportSession {
    shared: Arc<Shared>,
    connect: ConnectHook,
    /// Held across a whole connect or close, so that the two never overlap.
    reader: tokio::sync::Mutex<Option<Reader>>,
}

/// Without the screen, which may hold a secret.
impl fmt::Debug for TransportSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportSession")
            .field("options", &self.shared.options)
            .field("connected", &self.is_connected())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No holder leaves its data half-written, so a poisoned lock is usable.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn closed_here(why: &str) -> TransportClose {
    TransportClose::new(CloseInitiator::Local).with_detail(why)
}

fn new_emulator(cols: u16, rows: u16, encoding: Encoding) -> Result<TerminalEmulator, InvalidSize> {
    TerminalEmulator::new(EmulatorOptions {
        cols: cols.into(),
        rows: rows.into(),
        encoding,
        ..EmulatorOptions::default()
    })
}

impl TransportSession {
    /// Joins `transport` to a blank screen. `connect` opens the transport and
    /// is called by [`connect`](Self::connect).
    ///
    /// # Errors
    ///
    /// [`InvalidSize`] if the screen size is out of range.
    pub fn new(
        transport: Arc<dyn ConnectionTransport>,
        connect: ConnectHook,
        options: Options,
    ) -> Result<Self, InvalidSize> {
        let (cols, rows) = (options.cols, options.rows);
        let emulator = new_emulator(cols, rows, options.receive_encoding)?;
        Ok(Self {
            shared: Arc::new(Shared {
                transport,
                options,
                screen: Mutex::new(Screen {
                    emulator,
                    cols,
                    rows,
                }),
                link: watch::Sender::default(),
                changes: watch::Sender::new(0),
                watchers: Mutex::default(),
                control_watchers: Mutex::default(),
                captures: Mutex::default(),
            }),
            connect,
            reader: tokio::sync::Mutex::new(None),
        })
    }

    /// Opens the transport and starts reading it, replacing a connection
    /// there already is.
    ///
    /// # Errors
    ///
    /// Whatever the transport's opening fails with.
    pub async fn connect(&self) -> Result<(), TransportError> {
        let mut reader = self.reader.lock().await;
        if self.is_connected() {
            self.shared
                .link
                .send_modify(|link| link.close = Some(closed_here("reconnecting")));
        }
        self.end(&mut reader).await;
        (self.connect)().await?;
        self.shared.link.send_replace(Link {
            connected: true,
            close: None,
        });
        *reader = Some(Reader(tokio::spawn(reader::run(Arc::clone(&self.shared)))));
        Ok(())
    }

    /// Stops reading and closes the transport. Idempotent. Unless the
    /// connection had already ended, the close is recorded as this side's.
    ///
    /// # Errors
    ///
    /// Whatever the transport's closing fails with.
    pub async fn close(&self) -> Result<(), TransportError> {
        let mut reader = self.reader.lock().await;
        self.shared.link.send_modify(|link| {
            link.close
                .get_or_insert_with(|| closed_here("closed by client"));
        });
        self.end(&mut reader).await;
        self.shared.transport.disconnect().await
    }

    async fn end(&self, reader: &mut Option<Reader>) {
        // First, so that an error the ending causes is not taken for the
        // transport's own.
        self.shared.link.send_modify(|link| link.connected = false);
        if let Some(mut stopping) = reader.take() {
            stopping.0.abort();
            // Cancelled, or already over.
            let _ = (&mut stopping.0).await;
        }
    }

    /// The screen as it is.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        lock(&self.shared.screen).emulator.get_snapshot()
    }

    /// The screen as text with its colours, for a live renderer.
    #[must_use]
    pub fn ansi_screen(&self) -> String {
        lock(&self.shared.screen).emulator.ansi_screen()
    }

    /// Sends text, encoded as [`Options::send_encoding`] says.
    ///
    /// # Errors
    ///
    /// [`TransportError::InvalidParameter`] past [`MAX_SEND_BYTES`], or
    /// whatever the transport's send fails with.
    pub async fn send(&self, data: &str) -> Result<(), TransportError> {
        if data.len() > MAX_SEND_BYTES {
            return Err(TransportError::InvalidParameter {
                name: "data",
                reason: format!("longer than {MAX_SEND_BYTES} bytes"),
            });
        }
        let bytes = self.shared.options.send_encoding.encode(data);
        self.shared.transport.send(&bytes).await
    }

    /// Sends `keys` and waits for the output `options` describe.
    ///
    /// # Errors
    ///
    /// See [`send_and_expect`].
    pub async fn send_expect(
        &self,
        keys: &str,
        options: &ExpectOptions,
    ) -> Result<ExpectResult, SessionError> {
        send_and_expect(self, keys, options).await
    }

    /// Waits for the next screen change; false if none comes in time.
    pub async fn wait_for_update(&self, within: Duration) -> bool {
        self.wait_for_screen_change(within, None).await
    }

    /// Whether the connection is up.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.shared.link.borrow().connected
    }

    /// Resolves once the connection has ended, on whichever side, and all its
    /// output has been told. It does not keep the session alive.
    pub fn ended(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut link = self.shared.link.subscribe();
        async move {
            // An error means that the session itself is gone.
            let _ = link.wait_for(|link| !link.connected).await;
        }
    }

    /// How the connection ended; `None` until it has. A new connection
    /// clears it.
    #[must_use]
    pub fn close_info(&self) -> Option<TransportClose> {
        self.shared.link.borrow().close.clone()
    }

    /// The number of screen changes so far. Take it before sending, and pass
    /// it to [`wait_for_screen_change`](Self::wait_for_screen_change) to never
    /// act on a stale screen.
    #[must_use]
    pub fn screen_change_seq(&self) -> u64 {
        *self.shared.changes.borrow()
    }

    /// [`screen_change_seq`](Self::screen_change_seq) by the shorter name it
    /// has in every port.
    #[must_use]
    pub fn update_seq(&self) -> u64 {
        self.screen_change_seq()
    }

    /// Waits until the screen has changed more than `since` times, or once
    /// more for `None`; false if it does not in time.
    ///
    /// The reference answers `true` at a timeout with `None` if the screen
    /// had ever changed before. This waits for a change, as it says.
    pub async fn wait_for_screen_change(&self, within: Duration, since: Option<u64>) -> bool {
        let mut changes = self.shared.changes.subscribe();
        let since = since.unwrap_or_else(|| *changes.borrow());
        let changed = async { changes.wait_for(|seq| *seq > since).await.is_ok() };
        timeout(within.min(MAX_TIMEOUT), changed)
            .await
            .unwrap_or(false)
    }

    /// Shows `watcher` everything that arrives from now on.
    pub fn add_watch(&self, watcher: WatchFn) {
        lock(&self.shared.watchers).push(Arc::new(watcher));
    }

    /// Shows `watcher` every control frame from now on, of which there are
    /// none without [`Options::control_frames`].
    pub fn add_control_frame_watch(&self, watcher: ControlFrameFn) {
        lock(&self.shared.control_watchers).push(Arc::new(watcher));
    }

    /// Collects the output's last `max_chars` characters, at least one and at
    /// most [`MAX_CAPTURE_CHARS`], for as long as the capture is held.
    #[must_use]
    pub fn capture_output(&self, max_chars: usize) -> OutputCapture {
        OutputCapture::new(Arc::clone(&self.shared), max_chars)
    }

    /// Lends the emulator out, with the reader kept off it. `act` must not
    /// call back into the session.
    pub fn with_emulator<T>(&self, act: impl FnOnce(&mut TerminalEmulator) -> T) -> T {
        act(&mut lock(&self.shared.screen).emulator)
    }

    /// The screen's size.
    #[must_use]
    pub fn size(&self) -> (u16, u16) {
        let screen = lock(&self.shared.screen);
        (screen.cols, screen.rows)
    }

    /// Puts the screen at `cols` x `rows`, redrawn from `redraw`: the output
    /// that drew the current one. What a program drew for the real size and
    /// the old one clipped is gone from the old screen, so the screen is
    /// built anew rather than resized. Watchers are then told. The current
    /// size changes nothing.
    ///
    /// # Errors
    ///
    /// [`InvalidSize`], with the screen left as it was.
    pub fn resize(&self, cols: u16, rows: u16, redraw: &[u8]) -> Result<(), InvalidSize> {
        {
            let mut screen = lock(&self.shared.screen);
            if (cols, rows) == (screen.cols, screen.rows) {
                return Ok(());
            }
            let mut emulator = new_emulator(cols, rows, self.shared.options.receive_encoding)?;
            emulator.process(redraw);
            *screen = Screen {
                emulator,
                cols,
                rows,
            };
        }
        self.shared.changed();
        self.shared.tell(WatchEvent::Resized { cols, rows });
        Ok(())
    }
}

#[async_trait]
impl Session for TransportSession {
    async fn wait_for_update(&self, timeout: Duration) -> Result<bool, BoxError> {
        Ok(Self::wait_for_update(self, timeout).await)
    }

    fn snapshot(&self) -> Snapshot {
        Self::snapshot(self)
    }

    async fn send(&self, data: &str) -> Result<(), BoxError> {
        Ok(Self::send(self, data).await?)
    }

    fn is_connected(&self) -> bool {
        Self::is_connected(self)
    }
}

#[async_trait]
impl ExpectSession for TransportSession {
    async fn send(&self, data: &str) -> Result<(), BoxError> {
        Ok(Self::send(self, data).await?)
    }

    fn snapshot(&self) -> Snapshot {
        Self::snapshot(self)
    }

    fn screen_change_seq(&self) -> u64 {
        Self::screen_change_seq(self)
    }

    async fn wait_for_screen_change(
        &self,
        timeout: Duration,
        since: u64,
    ) -> Result<bool, BoxError> {
        Ok(Self::wait_for_screen_change(self, timeout, Some(since)).await)
    }
}
