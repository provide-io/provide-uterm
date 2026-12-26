// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Starting, stopping and the vocabulary of session states (Go
//! `on_started_test.go`, `lifecycle_state_test.go`, `routes_health_test.go`).

#![cfg(test)]

mod server_support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use futures_util::{FutureExt as _, StreamExt as _};
use provide_uterm::server::{
    AppState, MemoryRegistry, RouteGroup, Server, SessionLifecycle, SessionRegistry as _,
    StartedHook, WsUpgrade, DRAIN_TIMEOUT,
};
use server_support::{builder, config, session, within, TestServer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tower::ServiceExt as _;

fn plain() -> Server {
    builder(config(), &Arc::default()).build()
}

async fn status(server: &Server, path: &str) -> u16 {
    let request = Request::get(path).body(Body::empty()).unwrap();
    let response = server.handler().oneshot(request).await.unwrap();
    response.status().as_u16()
}

#[tokio::test]
async fn nothing_is_ready_before_the_start() {
    let server = plain();
    assert_eq!(status(&server, "/api/health").await, 503);
    assert_eq!(status(&server, "/readyz").await, 503);
    assert_eq!(status(&server, "/healthz").await, 200);
    server.state().mark_ready();
    assert_eq!(status(&server, "/api/health").await, 200);
    assert_eq!(status(&server, "/readyz").await, 200);
    assert!(server.state().uptime_s() >= 0.0);
}

fn hook(
    run: impl Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync + 'static,
) -> StartedHook {
    Arc::new(move |_| run())
}

/// The first client sees a server whose boot step is done.
#[tokio::test]
async fn the_boot_step_comes_first() {
    let done = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&done);
    let server = TestServer::start_with(config(), |builder| {
        builder.on_started(hook(move || {
            let flag = Arc::clone(&flag);
            async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                flag.store(true, Ordering::SeqCst);
            }
            .boxed()
        }))
    })
    .await;
    assert_eq!(server.get("/readyz", "").await.status, 200);
    assert!(done.load(Ordering::SeqCst));
    server.stop().await;
}

/// A stop does not wait for a boot step that hangs.
#[tokio::test]
async fn a_stop_cuts_a_stuck_boot_step_short() {
    let server = TestServer::start_with(config(), |builder| {
        builder.on_started(hook(|| std::future::pending().boxed()))
    })
    .await;
    // Connected, but not answered yet.
    let mut waiting = TcpStream::connect(server.address).await.unwrap();
    server.stop().await;
    assert_eq!(within(waiting.read(&mut [0; 8])).await.unwrap_or(0), 0);
}

#[tokio::test]
async fn a_boot_step_that_panics_does_no_harm() {
    let server = TestServer::start_with(config(), |builder| {
        builder.on_started(hook(|| async { panic!("boot") }.boxed()))
    })
    .await;
    assert_eq!(server.get("/readyz", "").await.status, 200);
    server.stop().await;
}

static LOOPS: AtomicUsize = AtomicUsize::new(0);

fn with_loop(state: &AppState) -> RouteGroup {
    RouteGroup::new(state).background(Arc::new(|_, mut stop| {
        async move {
            LOOPS.fetch_add(1, Ordering::SeqCst);
            let _ = stop.wait_for(|stop| *stop).await;
            LOOPS.fetch_add(10, Ordering::SeqCst);
        }
        .boxed()
    }))
}

#[tokio::test]
async fn loops_run_while_the_server_does() {
    let server = TestServer::start_with(config(), |builder| builder.routes(with_loop)).await;
    within(async {
        while LOOPS.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(LOOPS.load(Ordering::SeqCst), 1);
    server.stop().await;
    assert_eq!(LOOPS.load(Ordering::SeqCst), 11);
}

/// An idle kept-alive connection does not delay a stop, and once stopped the
/// port is closed.
#[tokio::test]
async fn stopping_closes_idle_connections() {
    let server = TestServer::start(config()).await;
    let address = server.address;
    let mut idle = TcpStream::connect(address).await.unwrap();
    let request = format!("GET /healthz HTTP/1.1\r\nHost: {address}\r\n\r\n");
    idle.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    while !answer.ends_with(r#"{"status":"ok"}"#) {
        let mut part = [0; 512];
        let read = within(idle.read(&mut part)).await.unwrap();
        assert_ne!(read, 0);
        answer.push_str(std::str::from_utf8(&part[..read]).unwrap());
    }
    let started = std::time::Instant::now();
    server.stop().await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(within(idle.read(&mut [0; 8])).await.unwrap_or(0), 0);
    assert!(TcpStream::connect(address).await.is_err());
}

/// A header block over the limit is refused rather than buffered.
#[tokio::test]
async fn huge_heads_are_refused() {
    let server = TestServer::start(config()).await;
    let filler = "x".repeat(256 * 1024);
    let reply = server
        .raw("GET", "/healthz", &[("X-Filler", &filler)], "")
        .await;
    assert_eq!(reply.status, 431);
    assert_eq!(server.get("/healthz", "").await.status, 200);
    server.stop().await;
}

#[test]
fn session_states_are_the_references() {
    let names = SessionLifecycle::ALL.map(SessionLifecycle::as_str);
    assert_eq!(names, ["stopped", "starting", "running", "error"]);
    for state in SessionLifecycle::ALL {
        assert_eq!(SessionLifecycle::parse(state.as_str()), Some(state));
        assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
    }
    // `waiting` and `deleted` are the control plane's words.
    for other in ["waiting", "deleted", "", "Running"] {
        assert_eq!(SessionLifecycle::parse(other), None);
    }
}

#[tokio::test]
async fn the_test_registry_behaves_like_one() {
    let registry = MemoryRegistry::new();
    registry.insert(session("a", None, "public"));
    let payload = server_support::object(serde_json::json!({"session_id": "b"}));
    let created = registry.create(payload.clone()).await.unwrap();
    assert_eq!(created.lifecycle_state, SessionLifecycle::Stopped);
    assert!(registry.create(payload).await.is_err());
    assert!(registry.start("b").await.unwrap().connected);
    let moded = registry.set_mode("b", "hijack").await.unwrap();
    assert_eq!(moded.input_mode, "hijack");
    assert!(registry.set_mode("b", "sideways").await.is_err());
    assert!(registry.start("c").await.is_err());
    registry.delete("a").await.unwrap();
    registry.delete("a").await.unwrap();
    assert_eq!(registry.count().await, 1);
    assert_eq!(registry.calls().last().unwrap(), "delete a");
}

#[tokio::test]
async fn a_client_that_is_done_sending_is_still_answered() {
    let server = TestServer::start_with(config(), |builder| {
        builder.routes(|state| {
            let slow = axum::routing::get(|| async {
                // Long enough for the end of the request to be seen first.
                tokio::time::sleep(Duration::from_millis(50)).await;
                "done"
            });
            RouteGroup::new(state).public("/t/slow", slow)
        })
    })
    .await;
    let mut client = TcpStream::connect(server.address).await.unwrap();
    let request = b"GET /t/slow HTTP/1.1\r\nhost: x\r\n\r\n";
    client.write_all(request).await.unwrap();
    client.shutdown().await.unwrap();
    let mut answer = String::new();
    within(client.read_to_string(&mut answer)).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer:?}");
    server.stop().await;
}

/// A request and a socket that would go on for ever: both are ended.
#[tokio::test]
async fn what_is_open_at_the_end_is_ended() {
    static ENTERED: Semaphore = Semaphore::const_new(0);
    let server = TestServer::start_with(config(), |builder| {
        builder.routes(|state| {
            let endless = axum::routing::get(|| async {
                ENTERED.add_permits(1);
                std::future::pending::<()>().await;
            });
            let deaf = axum::routing::get(|upgrade: WsUpgrade| async {
                upgrade.accept(|_sender, _reader| async {
                    ENTERED.add_permits(1);
                    std::future::pending::<()>().await;
                })
            });
            RouteGroup::new(state)
                .public("/t/endless", endless)
                .websocket("/t/deaf", deaf)
        })
    })
    .await;
    let mut client = TcpStream::connect(server.address).await.unwrap();
    let request = b"GET /t/endless HTTP/1.1\r\nhost: x\r\n\r\n";
    client.write_all(request).await.unwrap();
    let admin = server.tokens.admin.clone();
    let mut socket = server.websocket("/t/deaf", &admin).await.unwrap();
    let _both = within(ENTERED.acquire_many(2)).await.unwrap();

    tokio::time::pause();
    let begun = tokio::time::Instant::now();
    server.stop().await;
    assert_eq!(begun.elapsed().as_secs(), DRAIN_TIMEOUT.as_secs());
    let mut answer = Vec::new();
    let _ = within(client.read_to_end(&mut answer)).await;
    assert_eq!(answer, b"", "nothing was answered");
    let ended = within(socket.next()).await;
    assert!(!matches!(ended, Some(Ok(_))), "{ended:?}");
}
