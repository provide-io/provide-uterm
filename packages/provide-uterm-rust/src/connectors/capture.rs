// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `pty_capture` connector: a shell that writes what it draws to a Unix
//! socket, as the capture library hooked into a login does. Nothing is forked.
//!
//! The [`CaptureConnector`] of [`pty`](crate::pty) is polled for frames, as in
//! the reference; here it is driven as a transport instead, so that a session
//! and its emulated screen sit over it as over any other.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Map, Value};

use super::base::{lock, Label, TransportConnector};
use super::config::Config;
use super::{CaptureState, CaptureTransport, Connector, ConnectorError, OutputEvent, LOGGER};
use crate::emulator::{Encoding, InvalidSize};
use crate::pty::{CaptureConnector, TerminalSize};
use crate::session::Snapshot;
use crate::termsession::{Options, SendEncoding, TransportSession};
use crate::transports::{ConnectOptions, ConnectionTransport};
use crate::vt::MAX_DIMENSION;

/// The most rows of scrollback kept, whatever is asked for.
pub const MAX_SCROLLBACK_ROWS: usize = 100_000;

/// The newest rows, up to a number of them.
#[derive(Debug, Default)]
pub(super) struct Scrollback {
    capacity: usize,
    rows: VecDeque<String>,
}

impl Scrollback {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.min(MAX_SCROLLBACK_ROWS),
            rows: VecDeque::new(),
        }
    }

    pub(super) fn push(&mut self, row: &str) {
        if self.capacity == 0 {
            return;
        }
        // The oldest row's text is written over, so that a session scrolling
        // for days does not allocate for each row.
        let mut text = if self.rows.len() < self.capacity {
            String::new()
        } else {
            self.rows.pop_front().unwrap_or_default()
        };
        text.clear();
        text.push_str(row);
        self.rows.push_back(text);
    }

    pub(super) fn to_vec(&self) -> Vec<String> {
        self.rows.iter().cloned().collect()
    }
}

/// What a capture session carries across a restart. Kept here and not in the
/// emulator, which a resize replaces.
#[derive(Default)]
pub(super) struct Kept {
    pub(super) scrollback: Scrollback,
    /// What the next start paints first, once.
    restore: Option<Vec<u8>>,
}

/// Has the session's emulator hand over the rows that scroll off it, or, if
/// none are kept, not render them at all.
pub(super) fn watch_scrollback(session: &TransportSession, kept: &Arc<Mutex<Kept>>) {
    let sink = (lock(kept).scrollback.capacity > 0).then(|| {
        let kept = Arc::clone(kept);
        Box::new(move |row: &str| lock(&kept).scrollback.push(row)) as _
    });
    session.with_emulator(|emulator| emulator.set_scrollback_sink(sink));
}

pub(super) struct CaptureSession {
    inner: TransportConnector,
    capture: Arc<CaptureConnector>,
    kept: Arc<Mutex<Kept>>,
}

pub(super) fn capture(
    session_id: &str,
    display_name: &str,
    config: &Map<String, Value>,
) -> Result<CaptureSession, ConnectorError> {
    // The capture side checks its own configuration; only what decides who
    // may type is of interest here.
    let input_mode = Config::unchecked(config).input_mode()?;
    let capture = CaptureConnector::new(session_id, display_name, config.clone())?;
    check_size(capture.size().cols(), capture.size().rows())?;
    let path = capture.capture_socket().path().to_owned();
    let label = Label {
        session_id: session_id.to_owned(),
        kind: "pty_capture",
        upstream: vec![("upstream", format!("unix:{path}"))],
    };
    let capture = Arc::new(capture);
    let kept = Arc::new(Mutex::new(Kept::default()));
    let (source, state) = (Arc::clone(&capture), Arc::clone(&kept));
    let build = move || session_over(&source, &state);
    Ok(CaptureSession {
        inner: TransportConnector::new(label, input_mode, Box::new(build)),
        capture,
        kept,
    })
}

pub(super) fn check_size(cols: u16, rows: u16) -> Result<(), InvalidSize> {
    let fits = |side: u16| (1..=MAX_DIMENSION).contains(&i64::from(side));
    if fits(cols) && fits(rows) {
        return Ok(());
    }
    Err(InvalidSize {
        cols: cols.into(),
        rows: rows.into(),
    })
}

fn session_over(
    capture: &Arc<CaptureConnector>,
    kept: &Arc<Mutex<Kept>>,
) -> Result<Arc<TransportSession>, InvalidSize> {
    let transport = Arc::new(CaptureTransport::new(Arc::clone(capture)));
    let bound = Arc::clone(&transport);
    let connect = Box::new(move || {
        let transport = Arc::clone(&bound);
        Box::pin(async move { transport.connect("", 0, &ConnectOptions::default()).await }) as _
    });
    // The size the capture side has, not the configured one: after a geometry
    // frame they differ, and it will not be told again.
    let size = capture.size();
    let options = Options {
        cols: size.cols(),
        rows: size.rows(),
        send_encoding: SendEncoding::Utf8,
        // What a local program writes.
        receive_encoding: Encoding::Utf8,
        control_frames: false,
    };
    let session = Arc::new(TransportSession::new(transport.clone(), connect, options)?);
    // Before the session connects, so that no output comes first; and as part
    // of the redraw, for a resize before the program next clears.
    let restore = lock(kept).restore.take();
    if let Some(painted) = restore {
        session.with_emulator(|emulator| emulator.process(&painted));
        transport.seed_redraw(&painted);
    }
    watch_scrollback(&session, kept);
    // Weak, since the session holds the transport and so this hook.
    let (resizing, kept) = (Arc::downgrade(&session), Arc::clone(kept));
    transport.on_resize(Box::new(move |cols, rows, redraw| {
        let Some(session) = resizing.upgrade() else {
            return;
        };
        if let Err(error) = session.resize(cols, rows, redraw) {
            provide_telemetry::get_logger(Some(LOGGER))
                .warn(&format!("capture_resize_refused {error}"));
        }
        // Only now: the redraw scrolls off rows that were handed over before.
        watch_scrollback(&session, &kept);
    }));
    Ok(session)
}

impl CaptureState for CaptureSession {
    fn keep_scrollback(&self, lines: usize, rows: &[String]) {
        let mut scrollback = Scrollback::new(lines);
        for row in rows {
            scrollback.push(row);
        }
        lock(&self.kept).scrollback = scrollback;
    }

    fn scrollback(&self) -> Vec<String> {
        lock(&self.kept).scrollback.to_vec()
    }

    fn restore_screen(&self, screen: &str, cols: u16, rows: u16) -> Result<(), InvalidSize> {
        check_size(cols, rows)?;
        let size = TerminalSize::new(cols.into(), rows.into()).map_err(|_| InvalidSize {
            cols: cols.into(),
            rows: rows.into(),
        })?;
        self.capture.set_size(size);
        // A screen's rows are joined with LF, which a terminal takes for a
        // line feed alone.
        lock(&self.kept).restore = Some(screen.replace('\n', "\r\n").into_bytes());
        Ok(())
    }
}

#[async_trait]
impl Connector for CaptureSession {
    async fn start(&self) -> Result<(), ConnectorError> {
        self.inner.start().await
    }

    async fn stop(&self) -> Result<(), ConnectorError> {
        self.inner.stop().await
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    async fn handle_input(&self, data: &str) -> Result<(), ConnectorError> {
        self.inner.handle_input(data).await
    }

    fn handle_control(&self, action: &str) {
        self.inner.handle_control(action);
    }

    fn set_mode(&self, mode: &str) -> Result<(), ConnectorError> {
        self.inner.set_mode(mode)
    }

    fn reconfigure(&self, config: &Map<String, Value>) -> Result<bool, ConnectorError> {
        let tried = CaptureConnector::new("", "", config.clone())?;
        check_size(tried.size().cols(), tried.size().rows())?;
        Ok(self.capture.reconfigure(config.clone())?)
    }

    /// Empties the scrollback above the screen as well.
    fn clear(&self) {
        lock(&self.kept).scrollback.rows.clear();
        self.inner.clear();
    }

    fn snapshot(&self) -> Snapshot {
        self.inner.snapshot()
    }

    fn analysis(&self) -> String {
        self.inner.analysis()
    }

    fn events(&self) -> Vec<OutputEvent> {
        self.inner.events()
    }

    fn session(&self) -> Option<Arc<TransportSession>> {
        self.inner.session()
    }

    fn capture_state(&self) -> Option<&dyn CaptureState> {
        Some(self)
    }
}
