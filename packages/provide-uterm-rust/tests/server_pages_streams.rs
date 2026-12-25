// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session's events as they happen. Go: `routes_sse_cover_test.go` and the
//! stream half of `routes_viewers_test.go`.

#![cfg(test)]

mod server_sessions_support;
mod server_support;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::Request;
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{
    MemoryRegistry, RegistryResult, Server, ServerBuilder, ServerCore, SessionAnnotation,
    SessionListItem, SessionRegistry, SessionStatus, WatchParams,
};
use provide_uterm::serverconfig::{SessionDefinition, UtermServerConfig};
use serde_json::{json, Map, Value};
use server_sessions_support::{connect_worker, data, EventStream};
use server_support::{builder, config, session, token, within, TestServer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

const STREAM: &str = "/api/sessions/s1/events/stream";

/// A server, without a socket, that has the public session `s1`.
fn server(config: UtermServerConfig) -> Server {
    let registry = Arc::new(MemoryRegistry::new());
    registry.insert(session("s1", None, "public"));
    builder(config, &registry).build()
}

fn viewer() -> String {
    token("view1", "viewer", json!({}))
}

fn shared(who: &str) -> String {
    token(&format!("share:s1:{who}"), "viewer", json!({}))
}

fn heartbeat() -> Value {
    json!({"type": "heartbeat"})
}

fn publish(server: &Server, kind: &str, text: &str) {
    let text = data(json!({"data": text, "screen": text}));
    server.state().hub.append_event("s1", kind, text);
}

#[tokio::test]
async fn events_are_streamed_until_the_worker_goes() {
    let server = server(config());
    connect_worker(&server, "s1").await;
    let mut stream = EventStream::open(&server, STREAM, &viewer())
        .await
        .ok()
        .unwrap();
    publish(&server, "term", "hello-sse");
    let event = stream.soon().await.unwrap();
    assert_eq!(
        (&event["type"], &event["data"]["data"]),
        (&json!("term"), &json!("hello-sse"))
    );
    assert!(event["seq"].is_u64());
    server.state().hub.event_bus().unwrap().close_worker("s1");
    assert_eq!(stream.soon().await.unwrap()["type"], "worker_disconnected");
    assert_eq!(stream.soon().await, None);
    assert_eq!(server.state().open_streams("view1"), 0);
}

#[tokio::test]
async fn only_what_was_asked_for() {
    let server = server(config());
    connect_worker(&server, "s1").await;
    let path = format!("{STREAM}?event_types=%20input%20,,&pattern=yes");
    let mut some = EventStream::open(&server, &path, &viewer())
        .await
        .ok()
        .unwrap();
    // A list that names no type names them all.
    let path = format!("{STREAM}?event_types=,");
    let mut all = EventStream::open(&server, &path, &viewer())
        .await
        .ok()
        .unwrap();
    publish(&server, "term", "yes");
    publish(&server, "input", "no");
    publish(&server, "input", "yes");
    assert_eq!(some.soon().await.unwrap()["type"], "input");
    let mut texts = Vec::new();
    for _ in 0..3 {
        texts.push(all.soon().await.unwrap()["data"]["data"].take());
    }
    assert_eq!(texts, ["yes", "no", "yes"]);
}

/// The reference sends a 200 before it finds these out.
#[tokio::test]
async fn a_bad_request_is_refused_before_the_stream_starts() {
    let server = server(config());
    for query in [
        "pattern=(".to_owned(),
        "pattern=(a%2B)%2B%24".to_owned(),
        format!("pattern={}", "a".repeat(201)),
        format!("event_types={}", "a".repeat(501)),
    ] {
        let path = format!("{STREAM}?{query}");
        let refusal = EventStream::open(&server, &path, &viewer())
            .await
            .err()
            .unwrap();
        assert_eq!(refusal.0, 422, "{query}");
    }
    assert_eq!(server.state().open_streams("view1"), 0);
}

#[tokio::test]
async fn a_caller_has_so_many_streams_and_long_polls_at_once() {
    let mut config = config();
    config.max_connections_per_principal = 2;
    let server = server(config);
    let first = EventStream::open(&server, STREAM, &viewer())
        .await
        .ok()
        .unwrap();
    let _second = EventStream::open(&server, STREAM, &viewer())
        .await
        .ok()
        .unwrap();
    for path in [STREAM, "/api/sessions/s1/events/watch"] {
        let refusal = EventStream::open(&server, path, &viewer())
            .await
            .err()
            .unwrap();
        let expected = json!({"detail": "too many open event streams"});
        assert_eq!(refusal, (429, expected), "{path}");
    }
    // Others have their own.
    let oper = token("oper1", "operator", json!({}));
    assert!(EventStream::open(&server, STREAM, &oper).await.is_ok());
    // One that is hung up makes room.
    drop(first);
    within(async {
        while server.state().open_streams("view1") > 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(EventStream::open(&server, STREAM, &viewer()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_silent_stream_says_so_and_ends_after_an_hour() {
    let server = server(config());
    let mut stream = EventStream::open(&server, STREAM, &viewer())
        .await
        .ok()
        .unwrap();
    let opened = tokio::time::Instant::now();
    let mut heartbeats = 0;
    while let Some(item) = stream.next().await {
        assert_eq!(item, heartbeat());
        heartbeats += 1;
    }
    let lasted = opened.elapsed();
    assert_eq!(heartbeats, 60 * 60 / 15 - 1);
    assert_eq!(lasted.as_secs(), 60 * 60);
    assert_eq!(server.state().open_streams("view1"), 0);
}

/// A client that stops reading does not keep its place.
#[tokio::test(start_paused = true)]
async fn a_stalled_client_is_dropped() {
    let server = server(config());
    connect_worker(&server, "s1").await;
    let _stream = EventStream::open(&server, STREAM, &viewer())
        .await
        .ok()
        .unwrap();
    assert_eq!(server.state().open_streams("view1"), 1);
    for _ in 0..4 {
        publish(&server, "term", "x");
    }
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert_eq!(server.state().open_streams("view1"), 0);
}

#[tokio::test]
async fn a_revoked_share_viewers_stream_ends() {
    let server = server(config());
    connect_worker(&server, "s1").await;
    let state = server.state();
    let mut bob = EventStream::open(&server, STREAM, &shared("bob"))
        .await
        .ok()
        .unwrap();
    let mut owner = EventStream::open(&server, STREAM, &viewer())
        .await
        .ok()
        .unwrap();
    assert_eq!(state.end_revoked_streams("s1"), 0);
    let now = state.clock.wall() + 1.0;
    state.authz.revoke_share_viewers("s1", now, None).unwrap();
    assert_eq!(state.end_revoked_streams("elsewhere"), 0);
    assert_eq!(state.end_revoked_streams("s1"), 1);
    assert_eq!(
        state.end_revoked_streams("s1"),
        0,
        "told once, counted once"
    );
    let revoked = json!({"type": "viewer_access_revoked", "reason": "viewer access revoked"});
    assert_eq!(bob.soon().await, Some(revoked));
    assert_eq!(bob.soon().await, None);
    publish(&server, "term", "still here");
    assert_eq!(owner.soon().await.unwrap()["data"]["data"], "still here");
    // And no new one is opened.
    let refusal = EventStream::open(&server, STREAM, &shared("bob"))
        .await
        .err()
        .unwrap();
    assert_eq!(refusal.0, 403);
}

/// Whoever revokes them may not have got round to ending the streams.
#[tokio::test]
async fn an_event_after_the_revocation_is_not_sent() {
    let server = server(config());
    connect_worker(&server, "s1").await;
    let mut bob = EventStream::open(&server, STREAM, &shared("bob"))
        .await
        .ok()
        .unwrap();
    let state = server.state();
    let now = state.clock.wall() + 1.0;
    state.authz.revoke_share_viewers("s1", now, None).unwrap();
    publish(&server, "term", "for others");
    assert_eq!(bob.soon().await.unwrap()["type"], "viewer_access_revoked");
    assert_eq!(bob.soon().await, None);
}

/// A server that stops does not wait for the streams to end by themselves.
#[tokio::test]
async fn streams_end_when_the_server_stops() {
    let server = TestServer::start(config()).await;
    server.add_session("s1", None, "public");
    let mut stream = within(TcpStream::connect(server.address)).await.unwrap();
    let request = format!(
        "GET {STREAM} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\r\n",
        server.address, server.tokens.viewer,
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut head = [0; 15];
    within(stream.read_exact(&mut head)).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200 OK");
    let stopping = tokio::time::Instant::now();
    server.stop().await;
    assert!(stopping.elapsed() < Duration::from_secs(5));
    let mut rest = Vec::new();
    let _ = within(stream.read_to_end(&mut rest)).await;
}

/// A registry whose long polls last until they are let go.
struct Patient {
    sessions: MemoryRegistry,
    waiting: Notify,
    release: Notify,
}

type Status = RegistryResult<SessionStatus>;
type Object = Map<String, Value>;

#[async_trait]
impl SessionRegistry for Patient {
    async fn definition(&self, id: &str) -> Option<Arc<SessionDefinition>> {
        self.sessions.definition(id).await
    }

    async fn list(&self) -> Vec<SessionListItem> {
        self.sessions.list().await
    }

    async fn status(&self, id: &str) -> Status {
        self.sessions.status(id).await
    }

    async fn create(&self, payload: Object) -> Status {
        self.sessions.create(payload).await
    }

    async fn create_internal(&self, payload: Object) -> Status {
        self.sessions.create_internal(payload).await
    }

    async fn update(&self, id: &str, changes: Object) -> Status {
        self.sessions.update(id, changes).await
    }

    async fn delete(&self, id: &str) -> RegistryResult<()> {
        self.sessions.delete(id).await
    }

    async fn start(&self, id: &str) -> Status {
        self.sessions.start(id).await
    }

    async fn stop(&self, id: &str) -> Status {
        self.sessions.stop(id).await
    }

    async fn restart(&self, id: &str) -> Status {
        self.sessions.restart(id).await
    }

    async fn set_mode(&self, id: &str, mode: &str) -> Status {
        self.sessions.set_mode(id, mode).await
    }

    async fn flush_recording(&self, id: &str) -> RegistryResult<()> {
        self.sessions.flush_recording(id).await
    }

    async fn set_tunnel_connected(&self, id: &str, connected: bool) -> RegistryResult<()> {
        self.sessions.set_tunnel_connected(id, connected).await
    }

    async fn clear(&self, id: &str) -> Status {
        self.sessions.clear(id).await
    }

    async fn analyze(&self, id: &str) -> RegistryResult<Object> {
        self.sessions.analyze(id).await
    }

    async fn last_snapshot(&self, id: &str) -> RegistryResult<Option<Object>> {
        self.sessions.last_snapshot(id).await
    }

    async fn events(&self, id: &str, limit: usize) -> RegistryResult<Vec<Object>> {
        self.sessions.events(id, limit).await
    }

    async fn watch_events(&self, id: &str, params: WatchParams) -> RegistryResult<Object> {
        self.waiting.notify_one();
        self.release.notified().await;
        self.sessions.watch_events(id, params).await
    }

    async fn annotate(&self, id: &str, note: SessionAnnotation) -> RegistryResult<(f64, u64)> {
        self.sessions.annotate(id, note).await
    }
}

/// A server whose registry is a [`Patient`] one, and a long poll it is in.
fn polling(who: &str) -> (Server, Arc<Patient>, JoinHandle<(u16, Value)>) {
    let registry = Arc::new(Patient {
        sessions: MemoryRegistry::new(),
        waiting: Notify::new(),
        release: Notify::new(),
    });
    registry.sessions.insert(session("s1", None, "public"));
    let (config, sessions) = (config(), Arc::<Patient>::clone(&registry));
    let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    let server = ServerBuilder::new(config, core, sessions).test_mode(false);
    let server = server.build();
    server.state().mark_ready();
    let request = Request::get("/api/sessions/s1/events/watch?timeout_ms=30000")
        .header("authorization", format!("Bearer {who}"))
        .body(Body::empty())
        .unwrap();
    let answer = server.handler().oneshot(request);
    let poll = tokio::spawn(async move {
        let answer = answer.await.unwrap();
        let status = answer.status().as_u16();
        let body = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    });
    (server, registry, poll)
}

/// Go `TestALongPollInFlightWhenItsViewerIsRevokedAnswers403`.
#[tokio::test]
async fn a_long_poll_its_viewer_lost_the_right_to_is_a_403() {
    let (server, registry, poll) = polling(&shared("bob"));
    within(registry.waiting.notified()).await;
    let state = server.state();
    let now = state.clock.wall() + 1.0;
    state.authz.revoke_share_viewers("s1", now, None).unwrap();
    registry.release.notify_one();
    let expected = json!({"detail": "insufficient privileges"});
    assert_eq!(within(poll).await.unwrap(), (403, expected));
}

/// Neither a registry that does not come back nor a server that stops leaves
/// the caller waiting.
#[tokio::test(start_paused = true)]
async fn a_long_poll_ends_by_itself_and_with_the_server() {
    let nothing = json!({"events": [], "dropped_count": 0, "timed_out": true});
    let (_server, _registry, poll) = polling(&viewer());
    let started = tokio::time::Instant::now();
    assert_eq!(poll.await.unwrap(), (200, nothing.clone()));
    assert_eq!(started.elapsed().as_secs(), 35);

    let (server, registry, poll) = polling(&viewer());
    registry.waiting.notified().await;
    let started = tokio::time::Instant::now();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let serving = tokio::spawn(server.clone().serve(listener, async {}));
    assert_eq!(poll.await.unwrap(), (200, nothing));
    assert!(started.elapsed() < Duration::from_secs(30));
    serving.await.unwrap();
    assert_eq!(server.state().open_streams("view1"), 0);
}

/// The route tells the streams as well as the sockets, and counts both.
#[tokio::test]
async fn revoking_viewers_over_http_ends_their_streams() {
    let server = server(config());
    connect_worker(&server, "s1").await;
    let mut bob = EventStream::open(&server, STREAM, &shared("bob"))
        .await
        .ok()
        .unwrap();
    let mut other = EventStream::open(&server, STREAM, &viewer())
        .await
        .ok()
        .unwrap();
    let request = Request::post("/api/sessions/s1/viewers/revoke")
        .header(
            "authorization",
            format!("Bearer {}", token("admin1", "admin", json!({}))),
        )
        .body(Body::empty())
        .unwrap();
    let reply = server.handler().oneshot(request).await.unwrap();
    let body = to_bytes(reply.into_body(), 1 << 16).await.unwrap();
    let answer: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(answer["closed"], 1, "{answer}");
    let revoked = json!({"type": "viewer_access_revoked", "reason": "viewer access revoked"});
    assert_eq!(bob.soon().await, Some(revoked));
    assert_eq!(bob.soon().await, None);
    publish(&server, "term", "still here");
    assert_eq!(other.soon().await.unwrap()["data"]["data"], "still here");
}
