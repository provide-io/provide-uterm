// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `registry_worker_test.go` and `session_worker_test.go`: a session as a
//! worker of the hub, whose end of the connection the test holds.

use futures_util::{SinkExt as _, StreamExt as _};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_hdr_async, WebSocketStream};

use super::*;
use crate::controlchannel::{encode_terminal_data, Chunk, Decoder};

/// The hub's end of a worker's connection.
pub(super) struct Attached {
    socket: WebSocketStream<TcpStream>,
    decoder: Decoder,
    pending: Vec<Chunk>,
    path: String,
    authorization: String,
}

pub(super) async fn attached(hub: &TcpListener) -> Attached {
    let (socket, _) = within(hub.accept()).await.expect("a worker");
    let mut seen = (String::new(), String::new());
    #[allow(clippy::result_large_err)] // the callback's signature is tungstenite's.
    let note = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let auth = request.headers().get("authorization");
        let auth = auth.and_then(|v| v.to_str().ok()).unwrap_or_default();
        seen = (request.uri().to_string(), auth.to_owned());
        Ok(response)
    };
    let socket = within(accept_hdr_async(socket, note)).await;
    Attached {
        socket: socket.expect("a handshake"),
        decoder: Decoder::default(),
        pending: Vec::new(),
        path: seen.0,
        authorization: seen.1,
    }
}

impl Attached {
    /// The next control message of this type that `wanted` accepts.
    async fn next(
        &mut self,
        kind: &str,
        wanted: impl Fn(&Map<String, Value>) -> bool,
    ) -> Map<String, Value> {
        within(async {
            loop {
                while !self.pending.is_empty() {
                    if let Chunk::Control(frame) = self.pending.remove(0) {
                        if frame["type"] == kind && wanted(&frame) {
                            return frame;
                        }
                    }
                }
                let message = self.socket.next().await.expect("open").expect("a message");
                let text = match message {
                    Message::Text(text) => text.as_str().to_owned(),
                    Message::Binary(raw) => raw.iter().map(|b| char::from(*b)).collect(),
                    _ => continue,
                };
                self.pending = self.decoder.feed(&text).expect("frames");
            }
        })
        .await
    }

    /// What is printed, up to `last` or the end.
    async fn printed(&mut self, last: char) -> String {
        let mut seen = String::new();
        within(async {
            loop {
                for chunk in self.pending.drain(..) {
                    if let Chunk::Data(text) = chunk {
                        seen.push_str(&text);
                    }
                }
                if seen.ends_with(last) {
                    return;
                }
                match self.socket.next().await {
                    Some(Ok(Message::Text(text))) => {
                        self.pending = self.decoder.feed(text.as_str()).expect("frames");
                    }
                    Some(Ok(_)) => {}
                    _ => return,
                }
            }
        })
        .await;
        seen
    }

    pub(super) async fn hello(&mut self) -> Map<String, Value> {
        self.next("worker_hello", |_| true).await
    }

    /// Types into the session.
    async fn send(&mut self, keys: &str) {
        let text = encode_terminal_data(keys);
        self.socket.send(text.into()).await.expect("sent");
    }

    /// Waits for the worker to go.
    async fn gone(mut self) {
        within(async { while let Some(Ok(_)) = self.socket.next().await {} }).await;
    }
}

/// A hub to dial, and sessions that do.
pub(super) async fn linked(rig: &Rig) -> TcpListener {
    let hub = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = hub.local_addr().expect("address");
    rig.sessions.attach_to(
        format!("http://{address}"),
        Some("worker-secret".to_owned()),
    );
    hub
}

fn row(screen: &Map<String, Value>) -> &str {
    let text = screen["screen"].as_str().expect("text");
    text.lines().next().unwrap_or_default().trim_end()
}

#[tokio::test]
async fn a_started_session_is_a_worker_until_it_stops() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let mut peer = host.accept().await;
    let mut worker = attached(&hub).await;
    assert_eq!(worker.path, "/ws/worker/a/term");
    assert_eq!(worker.authorization, "Bearer worker-secret");
    assert_eq!(worker.hello().await["input_mode"], "open");
    peer.write_all(b"welcome").await.expect("sent");
    let screen = worker.next("snapshot", |s| row(s) == "welcome").await;
    assert_eq!(screen["cols"], 80);
    // Starting it again changes nothing.
    rig.start("a").await.expect("started");
    // What the hub sends is typed.
    worker.send("hi\r").await;
    typed(&mut peer, "hi").await;

    rig.sessions.stop("a").await.expect("stopped");
    worker.gone().await;
}

/// A program of this computer prints UTF-8 and an old board CP437, and either may
/// stop in the middle of a character. Viewers, whoever records them, and events
/// are given the text.
#[tokio::test]
async fn what_a_session_prints_reaches_the_hub_as_text() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    let url = format!("ws://127.0.0.1:{}/", host.port);
    let program =
        r"read x; printf 'h\303'; sleep 0.2; printf '\251llo \342\224\200\360\237\230\200!'";
    for (id, kind, config, want) in [
        (
            "a",
            "telnet",
            json!({"host": "127.0.0.1", "port": host.port}),
            "\u{2554}\u{2550}\u{2557}\u{e9}!",
        ),
        (
            "b",
            "pty",
            json!({"command": "/bin/sh", "args": ["-c", program]}),
            "h\u{e9}llo \u{2500}\u{1f600}!",
        ),
        (
            "c",
            "websocket",
            json!({ "url": url }),
            "\u{e9}\u{1f600}\u{c9}!",
        ),
    ] {
        rig.create(json!({"session_id": id, "connector_type": kind, "connector_config": config}))
            .await;
        // The other side goes when the row is done: what is not read yet would go
        // with it.
        let (hub_is_there, go) = tokio::sync::oneshot::channel::<()>();
        let other_side = async {
            match kind {
                "telnet" => {
                    let mut peer = host.accept().await;
                    go.await.expect("a hub");
                    peer.write_all(b"\xc9\xcd").await.expect("sent");
                    peer.write_all(b"\xbb\x82!").await.expect("sent");
                    std::future::pending::<()>().await;
                }
                "websocket" => {
                    let peer = tokio_tungstenite::accept_async(host.accept().await);
                    let mut peer = peer.await.expect("a handshake");
                    go.await.expect("a hub");
                    peer.send("\u{e9}\u{1f600}".into()).await.expect("sent");
                    // Bytes are a board's.
                    let bytes = Message::binary(&b"\x90!"[..]);
                    peer.send(bytes).await.expect("sent");
                    std::future::pending::<()>().await;
                }
                _ => std::future::pending().await,
            }
        };
        let session = async {
            rig.start(id).await.expect("started");
            let mut worker = attached(&hub).await;
            worker.hello().await;
            let _ = hub_is_there.send(());
            if kind == "pty" {
                worker.send("\n").await;
            }
            worker.printed('!').await
        };
        let printed = tokio::select! {
            printed = session => printed,
            () = other_side => String::new(),
        };
        assert!(printed.ends_with(want), "{kind}: {printed:?}");
        rig.sessions.stop(id).await.expect("stopped");
    }
}

#[tokio::test]
async fn a_deleted_session_leaves_the_hub() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let _peer = host.accept().await;
    let mut worker = attached(&hub).await;
    worker.hello().await;
    rig.sessions.delete("a").await.expect("deleted");
    worker.gone().await;
}

/// Its viewers would otherwise see the old screen until there is output.
#[tokio::test]
async fn a_cleared_screen_is_sent_to_the_viewers() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let mut peer = host.accept().await;
    let mut worker = attached(&hub).await;
    peer.write_all(b"secret stuff").await.expect("sent");
    worker.next("snapshot", |s| row(s) == "secret stuff").await;
    rig.sessions.clear("a").await.expect("cleared");
    worker.next("snapshot", |s| row(s).is_empty()).await;
    assert!(!rig.screen("a").await.contains("secret"));
}

/// The bridge of the first run would serve the terminal that is gone.
#[tokio::test]
async fn a_restarted_session_has_a_bridge_of_its_own() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let peer = host.accept().await;
    let mut first = attached(&hub).await;
    first.hello().await;
    drop(peer);
    first.gone().await;
    rig.start("a").await.expect("started");
    let mut peer = host.accept().await;
    let mut second = attached(&hub).await;
    peer.write_all(b"second run").await.expect("sent");
    second.next("snapshot", |s| row(s) == "second run").await;
}

/// The mode a bridge was made with would undo the one set since.
#[tokio::test]
async fn a_worker_that_reconnects_says_the_mode_there_is_now() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    let mut session = host.session("a");
    session.insert("input_mode".to_owned(), "hijack".into());
    rig.create(Value::Object(session)).await;
    rig.start("a").await.expect("started");
    let _peer = host.accept().await;
    let mut worker = attached(&hub).await;
    assert_eq!(worker.hello().await["input_mode"], "hijack");
    rig.sessions.set_mode("a", "open").await.expect("set");
    drop(worker);
    within(async {
        loop {
            // The old bridge may get one more connection in.
            let (socket, _) = hub.accept().await.expect("a worker");
            let Ok(socket) = tokio_tungstenite::accept_async(socket).await else {
                continue;
            };
            let mut worker = Attached {
                socket,
                decoder: Decoder::default(),
                pending: Vec::new(),
                path: String::new(),
                authorization: String::new(),
            };
            let Some(Ok(Message::Text(text))) = worker.socket.next().await else {
                continue;
            };
            worker.pending = worker.decoder.feed(text.as_str()).expect("frames");
            if worker.hello().await["input_mode"] == "open" {
                break;
            }
        }
    })
    .await;
    assert!(rig.status("a").await.connected, "the terminal stayed");
}

#[tokio::test]
async fn a_session_the_hub_cannot_reach_does_not_run() {
    let (rig, host) = (rig(), Host::new().await);
    // The worker's endpoint would become part of the query.
    rig.sessions.attach_to("http://hub.example/?", None);
    rig.create(Value::Object(host.session("a"))).await;
    let status = rig.start("a").await.expect("an answer");
    assert_eq!(status.lifecycle_state, SessionLifecycle::Stopped);
    assert!(status.last_error.is_some());
    // It hung up again.
    let mut peer = host.accept().await;
    let mut rest = Vec::new();
    within(peer.read_to_end(&mut rest)).await.expect("closed");
}

#[tokio::test]
async fn a_recorded_session_is_recorded_until_it_is_told_not_to() {
    let mut config = config();
    config.recording.enabled_by_default = true;
    let rig = rig_with(&config, Setup::default());
    let host = Host::new().await;
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    let status = rig.start("a").await.expect("started");
    assert!(status.recording_enabled && status.recording_available);
    let mut peer = host.accept().await;
    let mut worker = attached(&hub).await;
    worker.hello().await;
    peer.write_all(b"on the record").await.expect("sent");
    worker.next("snapshot", |s| row(s) == "on the record").await;
    let off = object(json!({"recording_enabled": false}));
    let status = rig.sessions.update("a", off).await.expect("changed");
    assert!(!status.recording_enabled);
    rig.sessions.stop("a").await.expect("stopped");
    let query = recording::Query::default();
    let events = rig.store.get_entries("a", &query).expect("events");
    let text = serde_json::to_string(&events).expect("json");
    assert!(text.contains("on the record"), "{text}");
}

pub(super) fn reference(state: &str) -> Value {
    crate::cli::testing::golden("sessionruntime_golden.json")[state].take()
}

/// Nobody stopped it, so it says why it is stopped, and what its program ran
/// is not run again.
#[tokio::test]
async fn a_session_whose_peer_hung_up_is_stopped() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let mut peer = host.accept().await;
    let mut worker = attached(&hub).await;
    worker.hello().await;
    peer.write_all(b"goodbye").await.expect("sent");
    drop(peer);
    // Its viewers still see what it said last.
    worker.next("snapshot", |s| row(s) == "goodbye").await;
    worker.gone().await;
    let ended = rig.settles("a", SessionLifecycle::Stopped).await;
    assert_eq!(wire(&ended), reference("upstream_ended"));
    let again = tokio::time::timeout(Duration::from_millis(100), host.listener.accept()).await;
    assert!(again.is_err(), "it was started again");
    // By somebody it is, and the reason is gone.
    let started = rig.start("a").await.expect("started");
    assert_eq!(wire(&started), reference("recovered"));
    let _peer = host.accept().await;
    attached(&hub).await.hello().await;
}

/// One that nobody serves ends as well.
#[tokio::test]
async fn a_session_without_a_hub_ends_with_its_peer() {
    let (rig, host) = (rig(), Host::new().await);
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    drop(host.accept().await);
    let ended = rig.settles("a", SessionLifecycle::Stopped).await;
    assert_eq!(wire(&ended), reference("upstream_ended"));
}

#[tokio::test]
async fn a_session_whose_hub_is_away_says_so_until_it_is_back() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let _peer = host.accept().await;
    let mut worker = attached(&hub).await;
    worker.hello().await;
    drop(worker);
    let before = tokio::time::Instant::now();
    // First it waits a little, and says so.
    let waits = rig.settles("a", SessionLifecycle::Error).await;
    assert!(waits.last_error.is_some() && !waits.connected);
    assert!(waits.stopped_at.is_none());
    let away = rig.settles("a", SessionLifecycle::Starting).await;
    assert!(before.elapsed() >= Duration::from_millis(200));
    let mut wanted = reference("reconnecting");
    assert!(away.last_error.is_some());
    // What the connection says of its end is no text of ours.
    wanted["last_error"] = json!(away.last_error);
    assert_eq!(wire(&away), wanted);
    attached(&hub).await.hello().await;
    let back = rig.settles("a", SessionLifecycle::Running).await;
    assert_eq!(wire(&back), reference("recovered"));
}

/// Asking once more would get the same answer.
#[tokio::test]
async fn a_session_that_the_hub_refuses_is_stopped() {
    for status in [401, 403, 404] {
        let (rig, host) = (rig(), Host::new().await);
        let hub = linked(&rig).await;
        rig.create(Value::Object(host.session("a"))).await;
        rig.start("a").await.expect("started");
        let mut peer = host.accept().await;
        let (mut worker, _) = within(hub.accept()).await.expect("a worker");
        let _ = within(worker.read(&mut [0; 4096]))
            .await
            .expect("a request");
        let answer = format!("HTTP/1.1 {status} No\r\ncontent-length: 0\r\n\r\n");
        worker.write_all(answer.as_bytes()).await.expect("sent");
        let ended = rig.settles("a", SessionLifecycle::Stopped).await;
        assert!(!ended.connected && ended.stopped_at.is_some());
        let error = ended.last_error.expect("a reason");
        assert!(error.contains(&status.to_string()), "{error}");
        // Its terminal went with it.
        let closed = within(peer.read_to_end(&mut Vec::new())).await;
        closed.expect("closed");
        let again = tokio::time::timeout(Duration::from_millis(400), hub.accept()).await;
        assert!(again.is_err(), "it asked again");
    }
}

/// Two workers of one id would displace each other for ever.
#[tokio::test]
async fn a_session_that_another_worker_took_over_is_stopped() {
    let (rig, host) = (rig(), Host::new().await);
    let hub = linked(&rig).await;
    rig.create(Value::Object(host.session("a"))).await;
    rig.start("a").await.expect("started");
    let mut peer = host.accept().await;
    let mut worker = attached(&hub).await;
    worker.hello().await;
    let code = u16::try_from(reference("replaced_close_code").as_u64().expect("a code"));
    let replaced = CloseFrame {
        code: code.expect("a code").into(),
        reason: "another connection of this worker took over".into(),
    };
    worker.socket.close(Some(replaced)).await.expect("closed");
    worker.gone().await;
    let ended = rig.settles("a", SessionLifecycle::Stopped).await;
    assert_eq!(wire(&ended), reference("replaced"));
    // Its terminal went with it.
    within(peer.read_to_end(&mut Vec::new()))
        .await
        .expect("closed");
}
