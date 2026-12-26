// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What every connector shares: a session that can be started again, the
//! input mode, and the output buffered from it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use provide_telemetry::get_logger;

use super::{Connector, ConnectorError, OutputEvent, MAX_EVENTS};
use crate::emulator::InvalidSize;
use crate::pty::InputMode;
use crate::session::Snapshot;
use crate::termsession::{TransportSession, WatchEvent};
use crate::transports::TransportError;

const LOGGER: &str = "uterm.connectors";

/// Makes a session that is not yet connected, one for each start.
pub type SessionFactory = Box<dyn Fn() -> Result<Arc<TransportSession>, InvalidSize> + Send + Sync>;

/// How a connector describes itself in its analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// The session it serves.
    pub session_id: String,
    /// The connector type.
    pub kind: &'static str,
    /// Lines such as `("host", "127.0.0.1")`. Never a credential.
    pub upstream: Vec<(&'static str, String)>,
}

#[derive(Default)]
struct State {
    session: Option<Arc<TransportSession>>,
    input_mode: InputMode,
    paused: bool,
}

/// Without the session, whose screen may hold a secret.
impl std::fmt::Debug for TransportConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransportConnector")
            .field("label", &self.label)
            .field("connected", &self.is_connected())
            .finish_non_exhaustive()
    }
}

/// Fed by the session's reader. Apart from [`State`], which holds the session,
/// so that the two do not keep each other alive.
#[derive(Default)]
pub(super) struct Output {
    received: u64,
    events: VecDeque<OutputEvent>,
}

impl Output {
    pub(super) fn push(&mut self, data: &[u8]) {
        let size = u64::try_from(data.len()).unwrap_or(u64::MAX);
        self.received = self.received.saturating_add(size);
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        self.events.push_back(OutputEvent {
            data: data.to_vec(),
            ts: since.map_or(0.0, |since| since.as_secs_f64()),
        });
    }
}

/// A connector over a transport. The types differ in the sessions they build
/// and in how they are labelled.
///
/// A connector of your own is a
/// [`ConnectionTransport`](crate::transports::ConnectionTransport) and one of
/// these around it: see `examples/custom_connector.rs`.
pub struct TransportConnector {
    label: Label,
    build: SessionFactory,
    /// Held across a whole start or stop.
    lifecycle: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    output: Arc<Mutex<Output>>,
    /// What the transport counted, where its output is not what was received.
    received: Option<Arc<AtomicU64>>,
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No holder leaves its data half-written, so a poisoned lock is usable.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A bool as the reference prints it.
pub(super) fn py_bool(value: bool) -> &'static str {
    if value {
        "True"
    } else {
        "False"
    }
}

impl TransportConnector {
    /// A stopped connector. Every start opens a new session from `build`.
    #[must_use]
    pub fn new(label: Label, input_mode: InputMode, build: SessionFactory) -> Self {
        Self {
            label,
            build,
            lifecycle: tokio::sync::Mutex::new(()),
            state: Mutex::new(State {
                input_mode,
                ..State::default()
            }),
            output: Arc::default(),
            received: None,
        }
    }

    /// Reports `received`, kept by the transport, as the bytes received.
    pub(super) fn counted_by(self, received: Arc<AtomicU64>) -> Self {
        Self {
            received: Some(received),
            ..self
        }
    }

    #[cfg(test)]
    pub(super) fn with_build(self, build: SessionFactory) -> Self {
        Self {
            build,
            received: None,
            ..self
        }
    }

    #[cfg(test)]
    pub(super) fn output(&self) -> &Mutex<Output> {
        &self.output
    }

    async fn close(&self) -> Result<(), ConnectorError> {
        let session = lock(&self.state).session.take();
        match session {
            Some(session) => Ok(session.close().await?),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl Connector for TransportConnector {
    async fn start(&self) -> Result<(), ConnectorError> {
        let _lifecycle = self.lifecycle.lock().await;
        if self.is_connected() {
            return Ok(());
        }
        // One whose upstream hung up: its transport is of no more use, and
        // how it closes is of no more interest.
        let _ = self.close().await;
        let session = (self.build)()?;
        let output = Arc::clone(&self.output);
        session.add_watch(Box::new(move |event| {
            if let WatchEvent::Output { data, .. } = event {
                if !data.is_empty() {
                    lock(&output).push(data);
                }
            }
        }));
        session.connect().await?;
        lock(&self.state).session = Some(session);
        Ok(())
    }

    async fn stop(&self) -> Result<(), ConnectorError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.close().await
    }

    fn is_connected(&self) -> bool {
        self.session().is_some_and(|session| session.is_connected())
    }

    async fn handle_input(&self, data: &str) -> Result<(), ConnectorError> {
        let Some(session) = self.session().filter(|session| session.is_connected()) else {
            return Ok(());
        };
        match session.send(data).await {
            // What the other end said last is still being read. The session is
            // over once that ends.
            Err(TransportError::Closed(closed)) => {
                let warning = format!("{}_connector send failed: {closed}", self.label.kind);
                get_logger(Some(LOGGER)).warn(&warning);
                Ok(())
            }
            Err(TransportError::NotConnected) => Ok(()),
            sent => Ok(sent?),
        }
    }

    fn handle_control(&self, action: &str) {
        match action {
            "pause" => lock(&self.state).paused = true,
            "resume" => lock(&self.state).paused = false,
            // A step has nothing to advance here, and the rest mean nothing.
            _ => {}
        }
    }

    fn set_mode(&self, mode: &str) -> Result<(), ConnectorError> {
        let input_mode = InputMode::from_name(mode)
            .ok_or_else(|| ConnectorError::InvalidMode(mode.to_owned()))?;
        let mut state = lock(&self.state);
        state.input_mode = input_mode;
        if input_mode == InputMode::Open {
            state.paused = false;
        }
        Ok(())
    }

    fn clear(&self) {
        lock(&self.output).events.clear();
        if let Some(session) = self.session() {
            session.with_emulator(|emulator| emulator.process(b"\x1b[2J\x1b[H"));
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.session()
            .map(|session| session.snapshot())
            .unwrap_or_default()
    }

    fn analysis(&self) -> String {
        let Label {
            session_id,
            kind,
            upstream,
        } = &self.label;
        let (input_mode, paused) = {
            let state = lock(&self.state);
            (state.input_mode, state.paused)
        };
        let mut lines = vec![format!("[{kind} session analysis — worker: {session_id}]")];
        lines.extend(
            upstream
                .iter()
                .map(|(key, value)| format!("{key}: {value}")),
        );
        lines.push(format!("input_mode: {}", input_mode.as_str()));
        lines.push(format!("paused: {}", py_bool(paused)));
        let received = match &self.received {
            Some(received) => received.load(Ordering::Relaxed),
            None => lock(&self.output).received,
        };
        lines.push(format!("bytes_received: {received}"));
        lines.push(format!("connected: {}", py_bool(self.is_connected())));
        lines.join("\n")
    }

    fn events(&self) -> Vec<OutputEvent> {
        lock(&self.output).events.iter().cloned().collect()
    }

    fn session(&self) -> Option<Arc<TransportSession>> {
        lock(&self.state).session.clone()
    }
}
