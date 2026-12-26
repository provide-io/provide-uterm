// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A hosted session as the worker its bridge serves, and what watches that
//! bridge.
//!
//! A session is a live connector and a worker the hub can address. All the hub
//! does to a session, such as pausing it for a hijack, goes through the
//! second.

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};

use super::keeper::CaptureKeeper;
use super::lock;
use crate::bridge::{BoxError, LinkError, Observer, Session, Watch, Worker};
use crate::cli::SessionRecorder;
use crate::connectors::{Connector, Notice};
use crate::pty::InputMode;

type Object = Map<String, Value>;

/// What a watch is told when the screen changed without any output.
fn repaint_note() -> Object {
    Object::from_iter([("resized".to_owned(), Value::Bool(true))])
}

/// What a watch is told of text put out.
fn text_note(text: &str) -> Object {
    Object::from_iter([("text".to_owned(), text.into())])
}

/// What a watch is told when a command typed decided who may type.
fn mode_note(mode: InputMode) -> Object {
    Object::from_iter([("input_mode".to_owned(), mode.as_str().into())])
}

/// A connector's session. The same one for as long as its bridge lives, since
/// a bridge attaches to each session it sees once.
struct ConnectorSession {
    connector: Arc<dyn Connector>,
    watches: Mutex<Vec<Watch>>,
}

impl Session for ConnectorSession {
    fn add_watch(&self, watch: Watch) {
        if !self.connector.has_screen() {
            return;
        }
        lock(&self.watches).push(Arc::clone(&watch));
        self.connector
            .add_watch(Box::new(move |notice| match notice {
                Notice::Output(data) => watch(&Object::new(), data),
                Notice::Text(text) => watch(&text_note(text), &[]),
                Notice::Repaint => watch(&repaint_note(), &[]),
                Notice::Mode(mode) => watch(&mode_note(mode), &[]),
            }));
    }

    fn send<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { Ok(self.connector.handle_input(data).await?) })
    }

    /// Does nothing: a connector cannot be resized from outside.
    fn set_size(&self, _cols: u16, _rows: u16) -> BoxFuture<'_, Result<(), BoxError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn snapshot(&self) -> Option<Object> {
        let shown = self.connector.has_screen();
        shown.then(|| screen_of(&*self.connector)).flatten()
    }
}

/// A connector's screen as it goes over the wire.
pub(super) fn screen_of(connector: &dyn Connector) -> Option<Object> {
    match serde_json::to_value(connector.snapshot()) {
        Ok(Value::Object(screen)) => Some(screen),
        _ => None,
    }
}

/// Serves a connector to a bridge.
pub(super) struct SessionWorker {
    session: Arc<ConnectorSession>,
}

impl SessionWorker {
    pub(super) fn new(connector: Arc<dyn Connector>) -> Self {
        Self {
            session: Arc::new(ConnectorSession {
                connector,
                watches: Mutex::default(),
            }),
        }
    }

    /// Has the connector begin a connection to the hub in `mode`, which is
    /// what the hub is told.
    pub(super) fn begin(&self, mode: &str) {
        // A bridge's mode is one of the two there are.
        let _ = self.session.connector.set_mode(mode);
    }

    /// Has the viewers sent the screen as it now is.
    pub(super) fn repaint(&self) {
        // Called without the lock: what a watch does is its own business.
        let watches = lock(&self.session.watches).clone();
        let note = repaint_note();
        for watch in watches {
            watch(&note, &[]);
        }
    }
}

impl Worker for SessionWorker {
    fn session(&self) -> Option<Arc<dyn Session>> {
        let session = &self.session;
        let shown = session.connector.has_screen();
        shown.then(|| Arc::<ConnectorSession>::clone(session) as _)
    }

    fn set_hijacked(&self, enabled: bool) -> BoxFuture<'_, Result<(), BoxError>> {
        let action = if enabled { "pause" } else { "resume" };
        self.session.connector.handle_control(action);
        Box::pin(std::future::ready(Ok(())))
    }

    fn request_step(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        self.session.connector.handle_control("step");
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Called whenever a session's connection to the hub changes.
pub(super) type LinkChanged = Box<dyn Fn(LinkChange<'_>) + Send + Sync>;

/// What happened to a session's connection to the hub.
#[derive(Clone, Copy)]
pub(super) enum LinkChange<'a> {
    /// One is being made.
    Tried,
    /// It was made.
    Up,
    /// It has ended, or was not made; `None` when this side ended it.
    Ended(Option<&'a LinkError>),
}

/// Everything that watches one session's bridge.
pub(super) struct SessionObserver {
    pub(super) recorder: Option<Arc<SessionRecorder>>,
    pub(super) keeper: Option<Arc<CaptureKeeper>>,
    pub(super) link_changed: LinkChanged,
}

impl SessionObserver {
    /// Whether the bridge is to offer screens as they settle.
    pub(super) fn wants_screens(&self) -> bool {
        self.keeper.is_some() || self.recorder.as_ref().is_some_and(|r| r.records_screens())
    }

    fn record(
        &self,
        call: impl FnOnce(&SessionRecorder) -> Result<(), BoxError>,
    ) -> Result<(), BoxError> {
        self.recorder.as_deref().map_or(Ok(()), call)
    }
}

impl Observer for SessionObserver {
    fn attempt_started(&self) {
        if let Some(recorder) = &self.recorder {
            recorder.attempt_started();
        }
        (self.link_changed)(LinkChange::Tried);
    }

    fn connected(&self) -> Result<(), BoxError> {
        (self.link_changed)(LinkChange::Up);
        self.record(Observer::connected)
    }

    fn frame_sent(&self, payload: &str, frame: &Object) -> Result<(), BoxError> {
        if let Some(keeper) = &self.keeper {
            if frame.get("type").and_then(Value::as_str) == Some("term") {
                keeper.output();
            }
        }
        self.record(|recorder| recorder.frame_sent(payload, frame))
    }

    fn wire_received(&self, text: &str) -> Result<(), BoxError> {
        self.record(|recorder| recorder.wire_received(text))
    }

    fn control_received(&self, message: &Object) -> Result<(), BoxError> {
        self.record(|recorder| recorder.control_received(message))
    }

    fn input_received(&self, data: &str) -> Result<(), BoxError> {
        self.record(|recorder| recorder.input_received(data))
    }

    fn record_settled_screen(&self, screen: &dyn Fn() -> Option<Object>) -> Result<(), BoxError> {
        if let Some(keeper) = &self.keeper {
            keeper.save_if_due();
        }
        // The bridge may offer screens for the keeper's sake alone.
        self.record(|recorder| {
            if recorder.records_screens() {
                recorder.record_settled_screen(screen)
            } else {
                Ok(())
            }
        })
    }

    fn attempt_ended(&self, error: Option<&LinkError>) {
        if let Some(recorder) = &self.recorder {
            recorder.attempt_ended(error);
        }
        (self.link_changed)(LinkChange::Ended(error));
    }
}
