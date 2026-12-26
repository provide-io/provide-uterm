// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A lease and the workers and tunnels that come and go under it, replayed from
//! the reference (corpus `workerlease`, whose generator says what a row tells).

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt as _, StreamExt as _};
use provide_uterm::hub::{
    Clock as _, SocketError, TermHub, TunnelSender, WorkerConn, WorkerSocket,
};
use provide_uterm::tunnelclient::{
    decode_frame, encode_control, encode_frame, CHANNEL_DATA, FLAG_DATA,
};
use serde_json::{json, Value};
use server_support::{golden, object, token, within, TestServer, WORKER_TOKEN};
use server_ws_kit::{browser, eventually, hub, Object, Peer, Setup};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message;

/// The last thing that a connection is sent when it is asked what it got.
const MARK: &str = "that is all";
/// What a connection prints when all that it said before is to be heard.
const SPOKEN: &str = "that was it";
/// Longer than any lease here.
const LONG: f64 = 61.0;
/// How long a newcomer has to get to where it waits.
const COMING: Duration = Duration::from_millis(100);
/// How a row says that the newcomer came between the pause and the lease.
const BETWEEN: &str = "in between";

/// A frame as the corpus tells it.
fn told(frame: &Object) -> Value {
    match frame["type"].as_str().unwrap() {
        "term" => json!(["text", frame["data"]]),
        "hijack_state" => json!(["hijack_state", frame.get("owner"), frame["input_mode"]]),
        "error" => json!(["error", frame["message"]]),
        kind => json!(["frame", kind, frame.get("action")]),
    }
}

/// A worker's or a tunnel's end of its connection to `s1`.
struct Agent {
    peer: Peer,
    is_tunnel: bool,
    hub: TermHub,
    pauses: Vec<Object>,
}

impl Agent {
    /// Connects, and is served when this returns.
    async fn connect(server: &TestServer, kind: &str, watcher: &mut Watcher) -> Self {
        let is_tunnel = kind == "tunnel";
        let path = if is_tunnel {
            "/tunnel/s1"
        } else {
            "/ws/worker/s1/term"
        };
        let socket = server.websocket(path, WORKER_TOKEN).await.unwrap();
        let mut agent = Self {
            peer: Peer::new(socket),
            is_tunnel,
            hub: hub(server),
            pauses: Vec::new(),
        };
        agent.is_heard(watcher).await;
        agent
    }

    async fn bytes(&mut self, frame: Vec<u8>) {
        let sent = self.peer.socket.send(Message::Binary(frame.into()));
        sent.await.unwrap();
    }

    async fn hello(&mut self, mode: &Value, watcher: &mut Watcher) {
        if mode.is_null() {
            return;
        }
        if self.is_tunnel {
            let open = json!({"type": "open", "input_mode": mode, "tunnel_type": "terminal"});
            self.bytes(encode_control(&object(open)).unwrap()).await;
        } else {
            let hello = json!({"type": "worker_hello", "input_mode": mode});
            self.peer.send(hello).await;
        }
        self.is_heard(watcher).await;
    }

    /// Waits until the server has taken in all that it said.
    async fn is_heard(&mut self, watcher: &mut Watcher) {
        if self.is_tunnel {
            let frame = encode_frame(CHANNEL_DATA, SPOKEN.as_bytes(), FLAG_DATA);
            self.bytes(frame).await;
        } else {
            let spoken = json!({"type": "term", "data": SPOKEN});
            self.peer.send(spoken).await;
        }
        watcher.hears(|frame| frame["type"] == "term").await;
    }

    /// All that it was sent since it was last asked.
    async fn got(&mut self) -> Vec<Value> {
        let mark = object(json!({"type": "input", "data": MARK}));
        assert!(self.hub.send_worker("s1", &mark, None).await);
        let mut got = Vec::new();
        loop {
            let item = if self.is_tunnel {
                let message = within(self.peer.socket.next()).await.unwrap().unwrap();
                let Message::Binary(bytes) = message else {
                    panic!("a tunnel is sent bytes only: {message:?}");
                };
                let frame = decode_frame(&bytes).unwrap();
                let text = String::from_utf8_lossy(&frame.payload).into_owned();
                json!(["bytes", frame.channel, text])
            } else {
                let frame = self.peer.next().await;
                if frame.get("action") == Some(&json!("pause")) {
                    self.pauses.push(frame.clone());
                }
                told(&frame)
            };
            if item.as_array().unwrap().last() == Some(&json!(MARK)) {
                return got;
            }
            got.push(item);
        }
    }

    /// The code with which the server closed it.
    async fn ended(mut self) -> u16 {
        self.peer.end().await.unwrap().0
    }
}

/// A worker's connection that takes its time with the pause.
struct Held {
    worker: WorkerConn,
    is_told: Arc<Semaphore>,
    go_on: Arc<Semaphore>,
}

#[async_trait]
impl WorkerSocket for Held {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        let sent = self.worker.socket().send_text(payload).await;
        if payload.contains("\"pause\"") {
            self.is_told.add_permits(1);
            self.go_on.acquire().await.unwrap().forget();
        }
        sent
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        self.worker.socket().close(code, reason).await
    }

    fn tunnel(&self) -> Option<&dyn TunnelSender> {
        self.worker.socket().tunnel()
    }
}

/// Puts such a connection in the place of the one that stands. Returns it with
/// what tells that it was told, and what lets it go on.
fn hold(hub: &TermHub) -> (WorkerConn, Arc<Semaphore>, Arc<Semaphore>) {
    let (is_told, go_on) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
    let mut state = hub.registry().get("s1").unwrap();
    let held = WorkerConn::new(Held {
        worker: state.worker_ws.take().unwrap(),
        is_told: Arc::clone(&is_told),
        go_on: Arc::clone(&go_on),
    });
    state.worker_ws = Some(held.clone());
    hub.registry().put("s1", state);
    (held, is_told, go_on)
}

/// The browser of an admin, and what it was told of workers and leases.
struct Watcher {
    peer: Peer,
    told: Vec<Value>,
}

impl Watcher {
    fn keep(&mut self, frame: &Object) {
        let kinds = ["hijack_state", "worker_connected", "worker_disconnected"];
        if kinds.iter().any(|kind| frame["type"] == *kind) {
            self.told.push(told(frame));
        }
    }

    async fn hears(&mut self, is_it: impl Fn(&Object) -> bool) {
        loop {
            let frame = self.peer.next().await;
            self.keep(&frame);
            if is_it(&frame) {
                return;
            }
        }
    }

    async fn asks(&mut self, what: &str, agent: &mut Agent) -> Value {
        let ask = match what {
            "input" => json!({"type": "input", "data": "x"}),
            _ => json!({"type": format!("hijack_{what}")}),
        };
        self.peer.send(ask).await;
        let gets: Vec<Value> = self.peer.heard().await.iter().map(told).collect();
        json!({"ask": what, "gets": gets, "got": agent.got().await})
    }
}

/// Who asks over HTTP, and with what lease.
struct Rest<'a> {
    server: &'a TestServer,
    admin: &'a str,
    another: &'a str,
    hijack_id: String,
}

impl Rest<'_> {
    async fn asks(&self, what: &str, agent: &mut Agent) -> Value {
        let (path, by) = if what == "acquire" {
            ("acquire".to_owned(), self.another)
        } else {
            (format!("{}/{what}", self.hijack_id), self.admin)
        };
        let body = match what {
            "heartbeat" => json!({"lease_s": 60}),
            "send" => json!({"keys": "x"}),
            "acquire" => json!({"owner": "two"}),
            _ => json!({}),
        };
        let path = format!("/worker/s1/hijack/{path}");
        let answer = self.server.send("POST", &path, by, Some(&body)).await;
        let error = if answer.status == 200 {
            Value::Null
        } else {
            answer.json()["error"].clone()
        };
        json!({"ask": what, "status": answer.status, "error": error, "got": agent.got().await})
    }
}

async fn case(row: &Value) -> Value {
    let (setup, clock) = Setup::new().manual_clock();
    let server = setup.start().await;
    server.add_session("s1", Some("root"), "private");
    let admin = token("root", "admin", json!({}));
    let another = token("two", "admin", json!({}));
    let hub = hub(&server);
    let mut now = json!({});
    for name in ["first", "taken", "how", "then", "says"] {
        now[name] = row[name].clone();
    }

    let (peer, _) = browser(&server, "s1", &admin).await;
    let mut watcher = Watcher {
        peer,
        told: Vec::new(),
    };
    let first = row["first"].as_str().unwrap();
    let mut agent = Agent::connect(&server, first, &mut watcher).await;
    agent.hello(&json!("hijack"), &mut watcher).await;
    agent.got().await;
    let mut rest = Rest {
        server: &server,
        admin: &admin,
        another: &another,
        hijack_id: String::new(),
    };
    watcher.told.clear();
    let by_rest = row["taken"] == "rest";
    // A tunnel is told nothing, so that nobody can come in between.
    let between = (row["how"] == BETWEEN && first == "worker").then(|| hold(&hub));
    if by_rest {
        let body = json!({"owner": "me", "lease_s": 60});
        let path = "/worker/s1/hijack/acquire";
        let answer = server.send("POST", path, &admin, Some(&body)).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        rest.hijack_id = answer.json()["hijack_id"].as_str().unwrap().to_owned();
    } else {
        let request = json!({"type": "hijack_request"});
        watcher.peer.send(request).await;
    }
    let owner = if by_rest { "other" } else { "me" };
    let is_taken = |frame: &Object| frame["type"] == "hijack_state" && frame["owner"] == owner;
    if let Some((_, is_told, _)) = &between {
        within(is_told.acquire()).await.unwrap().forget();
    } else {
        watcher.hears(is_taken).await;
    }
    now["first_got"] = agent.got().await.into();
    if row["how"] != BETWEEN {
        watcher.told.clear();
    }

    if row["how"] == "expired" {
        clock.set_monotonic(clock.monotonic() + LONG);
    }
    let is_gone = row["how"] == "gone";
    if is_gone {
        agent.peer.socket.close(None).await.unwrap();
        while watcher.told.len() < 2 {
            let frame = watcher.peer.next().await;
            watcher.keep(&frame);
        }
        eventually("it is gone", || !hub.has_worker_socket("s1")).await;
    }
    if let Some(then) = row["then"].as_str() {
        let goes_on = async {
            if let Some((held, _, go_on)) = &between {
                tokio::time::sleep(COMING).await;
                // It waits: a lease is told to whoever stands when it begins.
                let stands = hub.registry().get("s1").unwrap().worker_ws;
                assert_eq!(stands.as_ref(), Some(held));
                assert!(!hub.check_still_hijacked("s1"));
                go_on.add_permits(1);
            }
        };
        let (next, ()) = tokio::join!(Agent::connect(&server, then, &mut watcher), goes_on);
        let before = std::mem::replace(&mut agent, next);
        now["then_got"] = agent.got().await.into();
        now["first_ended"] = if is_gone {
            Value::Null
        } else {
            before.ended().await.into()
        };
        agent.hello(&row["says"], &mut watcher).await;
        now["then_got_after_hello"] = agent.got().await.into();
        for frame in watcher.peer.heard().await {
            watcher.keep(&frame);
        }
        now["watcher_got"] = std::mem::take(&mut watcher.told).into();
    }
    let leased = hub.check_still_hijacked("s1");
    let is_open = hub.is_input_open_mode("s1");
    now["mode"] = json!(if is_open { "open" } else { "hijack" });
    now["leased"] = leased.into();
    let mut asked = Vec::new();
    if by_rest {
        for what in ["heartbeat", "send", "step", "acquire", "release"] {
            asked.push(rest.asks(what, &mut agent).await);
        }
    } else {
        if leased {
            asked.push(rest.asks("acquire", &mut agent).await);
        }
        for what in ["input", "step", "release"] {
            asked.push(watcher.asks(what, &mut agent).await);
        }
    }
    now["asked"] = asked.into();
    if row["then"] == "worker" && leased {
        let [pause] = &mut agent.pauses[..] else {
            panic!("one pause: {:?}", agent.pauses);
        };
        assert!(pause.shift_remove("ts").unwrap().is_f64());
        let id = pause.shift_remove("hijack_id");
        let id = id.as_ref().map_or("", |id| id.as_str().unwrap());
        assert_eq!(id, rest.hijack_id);
        now["pause"] = pause.clone().into();
    }
    // The server waits for whoever is still there.
    drop((agent, watcher));
    server.stop().await;
    now
}

/// The reference lets a newcomer stand at once and tells it of the lease
/// afterwards. Here it waits, and is told before it stands: everybody gets the
/// same, in another order.
fn in_any_order(mut row: Value) -> Value {
    for name in ["then_got", "watcher_got"] {
        let got = row[name].as_array_mut().unwrap();
        got.sort_by_key(ToString::to_string);
    }
    row
}

#[tokio::test]
async fn a_lease_outlives_whoever_it_was_taken_on() {
    let golden = golden("workerlease");
    let rows = golden["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 48);
    let mut differ = Vec::new();
    for row in rows {
        let (mut now, mut row) = (case(row).await, row.clone());
        if row["how"] == BETWEEN {
            (now, row) = (in_any_order(now), in_any_order(row));
        }
        for (name, want) in row.as_object().unwrap() {
            if now[name] != *want {
                let which = ["first", "taken", "how", "then", "says"].map(|key| &row[key]);
                differ.push(format!("{which:?} {name}: {} not {want}", now[name]));
            }
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}
