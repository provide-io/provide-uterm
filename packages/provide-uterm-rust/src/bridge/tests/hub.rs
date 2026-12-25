// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A recording worker and an in-process hub on a loopback port.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::{ready, BoxFuture};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Map, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_hdr_async, WebSocketStream};

use crate::bridge::{lock, BoxError, BridgeConfig, Session, TermBridge, Watch, Worker};
use crate::controlchannel::{encode_control_frame, encode_terminal_data, Chunk, Decoder};

/// Long enough for a loaded machine, and only ever reached by a failure.
pub(super) const WAIT: Duration = Duration::from_secs(10);

pub(super) type Object = Map<String, Value>;

pub(super) fn object(value: Value) -> Object {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// Awaits `future`, failing the test after [`WAIT`].
pub(super) async fn soon<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// Polls `condition` until it holds.
pub(super) async fn until(what: &str, condition: impl Fn() -> bool) {
    soon(what, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

fn result(fails: bool) -> BoxFuture<'static, Result<(), BoxError>> {
    Box::pin(ready(if fails {
        Err("worker exploded".into())
    } else {
        Ok(())
    }))
}

/// A session that records what it is told. With `fails`, every call errors.
#[derive(Default)]
pub(super) struct FakeSession {
    pub(super) snapshot: Option<Object>,
    pub(super) fails: bool,
    pub(super) watches: Mutex<Vec<Watch>>,
    pub(super) keys: Mutex<Vec<String>>,
    pub(super) sizes: Mutex<Vec<(u16, u16)>>,
}

impl FakeSession {
    pub(super) fn showing(snapshot: Value) -> Self {
        Self {
            snapshot: Some(object(snapshot)),
            ..Self::default()
        }
    }

    /// Reports a screen update to every watcher.
    pub(super) fn fire(&self, state: Value, raw: &[u8]) {
        let state = object(state);
        let watches = lock(&self.watches).clone();
        for watch in watches {
            watch(&state, raw);
        }
    }

    pub(super) fn keys(&self) -> Vec<String> {
        lock(&self.keys).clone()
    }
}

impl Session for FakeSession {
    fn add_watch(&self, watch: Watch) {
        lock(&self.watches).push(watch);
    }

    fn send<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        lock(&self.keys).push(data.to_owned());
        result(self.fails)
    }

    fn set_size(&self, cols: u16, rows: u16) -> BoxFuture<'_, Result<(), BoxError>> {
        lock(&self.sizes).push((cols, rows));
        result(self.fails)
    }

    fn snapshot(&self) -> Option<Object> {
        self.snapshot.clone()
    }
}

/// A worker that records what it is told.
#[derive(Default)]
pub(super) struct FakeWorker {
    pub(super) session: Option<Arc<FakeSession>>,
    pub(super) fails: bool,
    pub(super) hijacks: Mutex<Vec<bool>>,
    pub(super) steps: Mutex<usize>,
}

impl FakeWorker {
    pub(super) fn with(session: FakeSession) -> (Arc<Self>, Arc<FakeSession>) {
        let session = Arc::new(session);
        let worker = Self {
            session: Some(session.clone()),
            ..Self::default()
        };
        (Arc::new(worker), session)
    }

    pub(super) fn hijacks(&self) -> Vec<bool> {
        lock(&self.hijacks).clone()
    }
}

impl Worker for FakeWorker {
    fn session(&self) -> Option<Arc<dyn Session>> {
        self.session.clone().map(|s| s as Arc<dyn Session>)
    }

    fn set_hijacked(&self, enabled: bool) -> BoxFuture<'_, Result<(), BoxError>> {
        lock(&self.hijacks).push(enabled);
        result(self.fails)
    }

    fn request_step(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        *lock(&self.steps) += 1;
        result(self.fails)
    }
}

/// A listening hub; each accepted worker is a [`HubSide`].
pub(super) struct FakeHub {
    listener: TcpListener,
    pub(super) url: String,
}

impl FakeHub {
    pub(super) async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        Self { listener, url }
    }

    /// Accepts the next worker connection.
    pub(super) async fn accept(&self) -> HubSide {
        soon("a worker to connect", async {
            let (socket, _) = self.listener.accept().await.unwrap();
            let mut seen = (String::new(), String::new());
            #[allow(clippy::result_large_err)] // the callback's signature is tungstenite's.
            let note = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
                let auth = request.headers().get("authorization");
                let auth = auth.map(|v| v.to_str().unwrap().to_owned());
                seen = (request.uri().to_string(), auth.unwrap_or_default());
                Ok(response)
            };
            let socket = accept_hdr_async(socket, note).await.unwrap();
            HubSide {
                socket,
                decoder: Decoder::default(),
                pending: Vec::new(),
                path: seen.0,
                authorization: seen.1,
            }
        })
        .await
    }

    /// Accepts the next connection and refuses its handshake.
    pub(super) async fn refuse(&self, status: u16) {
        let (socket, _) = self.listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)] // the callback's signature is tungstenite's.
        let refuse = |_: &Request, _: Response| -> Result<Response, ErrorResponse> {
            let mut response = ErrorResponse::new(None);
            *response.status_mut() = status.try_into().unwrap();
            Err(response)
        };
        assert!(accept_hdr_async(socket, refuse).await.is_err());
    }

    /// Accepts the TCP connection of the next worker and leaves it there.
    pub(super) async fn accept_silently(&self) -> TcpStream {
        self.listener.accept().await.unwrap().0
    }

    /// A bridge to this hub that retries at once.
    pub(super) fn bridge(&self, worker: Arc<FakeWorker>) -> TermBridge {
        self.bridge_with(worker, |_| {})
    }

    pub(super) fn bridge_with(
        &self,
        worker: Arc<FakeWorker>,
        change: impl FnOnce(&mut BridgeConfig),
    ) -> TermBridge {
        let mut config = BridgeConfig::new(worker, "w1", self.url.as_str());
        config.snapshot_debounce = Duration::from_millis(5);
        change(&mut config);
        TermBridge::with_backoff(config, vec![Duration::from_millis(1)]).unwrap()
    }
}

/// The hub's end of one worker connection.
pub(super) struct HubSide {
    pub(super) socket: WebSocketStream<TcpStream>,
    decoder: Decoder,
    pending: Vec<Chunk>,
    pub(super) path: String,
    pub(super) authorization: String,
}

impl HubSide {
    pub(super) async fn control(&mut self, message: Value) {
        self.text(encode_control_frame(&object(message))).await;
    }

    pub(super) async fn data(&mut self, data: &str) {
        self.text(encode_terminal_data(data)).await;
    }

    pub(super) async fn text(&mut self, text: impl Into<String>) {
        self.socket.send(Message::text(text.into())).await.unwrap();
    }

    /// The next thing the worker sent.
    pub(super) async fn next(&mut self) -> Chunk {
        soon("a frame from the worker", async {
            while self.pending.is_empty() {
                match self.socket.next().await.unwrap().unwrap() {
                    Message::Text(text) => {
                        self.pending = self.decoder.feed(text.as_str()).unwrap();
                    }
                    Message::Ping(_) => {}
                    other => panic!("worker sent {other:?}"),
                }
            }
            self.pending.remove(0)
        })
        .await
    }

    /// The next control frame of a type, skipping everything else.
    pub(super) async fn next_control(&mut self, kind: &str) -> Object {
        loop {
            if let Chunk::Control(frame) = self.next().await {
                if frame["type"] == kind {
                    return frame;
                }
            }
        }
    }

    /// The next terminal output, skipping control frames.
    pub(super) async fn next_data(&mut self) -> String {
        loop {
            if let Chunk::Data(data) = self.next().await {
                return data;
            }
        }
    }
}
