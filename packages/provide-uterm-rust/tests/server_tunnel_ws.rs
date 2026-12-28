// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/tunnel/{worker_id}`: agents over real sockets, down to the client the
//! commands use. Ports `ws_tunnel_test.go` and `ws_tunnel_cover_test.go`.

#![cfg(test)]

mod server_support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt as _, StreamExt as _};
use proptest::prelude::*;
use provide_uterm::controlchannel::Chunk;
use provide_uterm::hub::{
    BrowserConn, BrowserSocket, RestHijackRequest, Role, SocketError, WorkerConn, WorkerSocket,
};
use provide_uterm::server::{FrameReader, TunnelMessage};
use provide_uterm::tunnelclient::{
    create_tunnel, encode_control, encode_frame, Client, InspectSession, InterceptGate,
    ProxyLimits, TunnelInfo, CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, FLAG_DATA, FLAG_EOF,
};
use serde_json::{json, Value};
use server_support::{config, object, token, within, TestServer, WORKER_TOKEN};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

type Socket = WebSocketStream<TcpStream>;

/// Waits until `ready` says so.
async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let wait = async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let done = tokio::time::timeout(server_support::WAIT, wait).await;
    assert!(done.is_ok(), "never: {what}");
}

async fn connect(server: &TestServer, id: &str) -> Socket {
    let path = format!("/tunnel/{id}");
    let socket = server.websocket(&path, WORKER_TOKEN).await.unwrap();
    let hub = &server.server.state().hub;
    until("the agent is registered", || hub.registry().contains(id)).await;
    socket
}

async fn send(socket: &mut Socket, frame: Vec<u8>) {
    socket.send(Message::Binary(frame.into())).await.unwrap();
}

async fn say(socket: &mut Socket, text: &str) {
    send(
        socket,
        encode_frame(CHANNEL_DATA, text.as_bytes(), FLAG_DATA),
    )
    .await;
}

async fn control(socket: &mut Socket, message: Value) {
    send(socket, encode_control(&object(message)).unwrap()).await;
}

async fn close_of(socket: &mut Socket) -> (u16, String) {
    loop {
        match within(socket.next()).await {
            Some(Ok(Message::Close(Some(frame)))) => {
                return (frame.code.into(), frame.reason.to_string());
            }
            Some(Ok(_)) => {}
            other => panic!("expected a close, got {other:?}"),
        }
    }
}

/// A browser of the hub that writes down what it is sent.
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl BrowserSocket for Screen {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.0.lock().unwrap().push(payload.to_owned());
        Ok(())
    }
}

impl Screen {
    async fn watch(server: &TestServer, id: &str) -> (Self, BrowserConn) {
        let screen = Self::default();
        let conn = BrowserConn::new(screen.clone());
        let hub = &server.server.state().hub;
        let registered = hub.register_browser(id, &conn, Role::Admin, false).await;
        assert!(registered.is_ok());
        (screen, conn)
    }

    fn read(&self) -> (String, Vec<Value>) {
        let mut reader = FrameReader::new(1 << 20);
        let (mut text, mut frames) = (String::new(), Vec::new());
        for message in self.0.lock().unwrap().iter() {
            for chunk in reader.read(message).unwrap() {
                match chunk {
                    Chunk::Data(data) => text.push_str(&data),
                    Chunk::Control(frame) | Chunk::Garbled(frame) => {
                        frames.push(Value::Object(frame.clone()));
                    }
                }
            }
        }
        (text, frames)
    }

    fn text(&self) -> String {
        self.read().0
    }

    fn frames(&self, kind: &str) -> Vec<Value> {
        let frames = self.read().1.into_iter();
        frames.filter(|frame| frame["type"] == kind).collect()
    }
}

#[tokio::test]
async fn an_agent_is_a_worker_like_any_other() {
    let server = TestServer::start(config()).await;
    let hub = &server.server.state().hub;
    let (screen, _) = Screen::watch(&server, "tun").await;
    let mut agent = connect(&server, "tun").await;
    until("connected is told", || {
        !screen.frames("worker_connected").is_empty()
    })
    .await;

    control(&mut agent, json!({"type": "open", "input_mode": "hijack"})).await;
    let mode = || hub.is_input_open_mode("tun");
    until("the mode is set", || !mode()).await;
    // A mode there is not changes nothing.
    control(&mut agent, json!({"type": "open", "input_mode": "root"})).await;
    control(&mut agent, json!({"type": "resize", "cols": 1, "rows": 1})).await;
    control(
        &mut agent,
        json!({
            "type": "snapshot", "screen": "hello", "cols": 0, "rows": "30",
            "cursor": {"x": 5, "y": 0}, "ts": 12.5,
        }),
    )
    .await;
    until("the screen arrives", || {
        !screen.frames("snapshot").is_empty()
    })
    .await;
    assert!(!mode());
    let snapshot = &screen.frames("snapshot")[0];
    let events = server.server.state().hub.get_recent_events("tun", 100);
    let event = events.iter().find(|event| event["type"] == "snapshot");
    assert_eq!(event.unwrap()["data"]["event_seq"], snapshot["event_seq"]);
    assert_eq!(snapshot["screen"], "hello");
    assert_eq!(
        (&snapshot["cols"], &snapshot["rows"]),
        (&json!(80), &json!(30))
    );

    // What browsers type arrives as bytes.
    let input = object(json!({"type": "input", "data": "l\u{e9}\r"}));
    assert!(hub.send_worker("tun", &input, None).await);
    let typed = within(agent.next()).await.unwrap().unwrap();
    let expected = encode_frame(CHANNEL_DATA, "l\u{e9}\r".as_bytes(), FLAG_DATA);
    assert_eq!(typed, Message::Binary(expected.into()));

    agent.close(None).await.unwrap();
    until("disconnected is told", || {
        !screen.frames("worker_disconnected").is_empty()
    })
    .await;
    server.stop().await;
}

#[tokio::test]
async fn characters_split_between_messages_survive() {
    let server = TestServer::start(config()).await;
    let (screen, _) = Screen::watch(&server, "tun").await;
    let mut agent = connect(&server, "tun").await;
    for byte in "h\u{e9}\u{1f600}!".as_bytes() {
        send(&mut agent, encode_frame(CHANNEL_DATA, &[*byte], FLAG_DATA)).await;
    }
    until("the end arrives", || screen.text().ends_with('!')).await;
    assert_eq!(screen.text(), "h\u{e9}\u{1f600}!");
}

/// Each channel has its own unfinished character, which is broken once the
/// channel or the connection has ended.
#[tokio::test]
async fn a_character_waits_for_the_rest_of_its_channel() {
    let server = TestServer::start(config()).await;
    let (screen, _) = Screen::watch(&server, "tun").await;
    let mut agent = connect(&server, "tun").await;
    let other = CHANNEL_DATA + 7;
    for frame in [
        encode_frame(CHANNEL_DATA, b"a\xe2\x82", FLAG_DATA),
        encode_frame(other, b"b\xf0\x9f", FLAG_DATA),
        encode_frame(CHANNEL_DATA, b"\xac", FLAG_DATA),
        encode_frame(other, b"\x98\x80\x80c\xc3", FLAG_DATA),
        encode_frame(CHANNEL_DATA, b"\xe2", FLAG_DATA),
        encode_frame(other, b"", FLAG_EOF),
        encode_frame(other, b"\xa9d", FLAG_DATA),
    ] {
        send(&mut agent, frame).await;
    }
    let told = "ab\u{20ac}\u{1f600}\u{fffd}c\u{fffd}\u{fffd}d";
    until("the end arrives", || screen.text().ends_with('d')).await;
    assert_eq!(screen.text(), told);
    agent.close(None).await.unwrap();
    until("disconnected is told", || {
        !screen.frames("worker_disconnected").is_empty()
    })
    .await;
    assert_eq!(screen.text(), format!("{told}\u{fffd}"));
}

#[tokio::test]
async fn nonsense_is_skipped_and_forged_frames_do_not_pass() {
    let server = TestServer::start(config()).await;
    let (screen, _) = Screen::watch(&server, "tun").await;
    let mut agent = connect(&server, "tun").await;
    let http = |text: &str| encode_frame(CHANNEL_HTTP, text.as_bytes(), FLAG_DATA);
    for frame in [
        vec![],
        vec![1],
        vec![0xFE, FLAG_EOF],
        vec![CHANNEL_DATA, FLAG_DATA],
        vec![CHANNEL_CONTROL, FLAG_DATA, 0, 1],
        http("{not json"),
        http("[1]"),
        http("\u{0}"),
        // Would tell browsers that somebody else holds the session.
        http(r#"{"type":"hijack_state","hijacked":true,"owner":"me"}"#),
        http(r#"{"type":7}"#),
        http(r#"{"url":"/x"}"#),
        encode_control(&object(json!({"type": "snapshot", "cursor": 7}))).unwrap(),
    ] {
        send(&mut agent, frame).await;
    }
    agent.send(Message::Text("text".into())).await.unwrap();
    say(&mut agent, "SENTINEL").await;
    until("the sentinel arrives", || screen.text() == "SENTINEL").await;
    let forged = screen.frames("hijack_state");
    assert!(
        forged.iter().all(|frame| frame["owner"] != "me"),
        "{forged:?}"
    );
    assert_eq!(screen.frames("snapshot").len(), 0);
    // The one without a type is on record as `http`.
    let events = server.server.state().hub.get_recent_events("tun", 100);
    let recorded = events.iter().filter(|event| event["type"] == "http");
    assert_eq!(recorded.count(), 1);
}

#[tokio::test]
async fn only_its_own_agent_may_serve_a_tunnel() {
    let server = TestServer::start(config()).await;
    let made = register(&server).await;
    let other = register(&server).await;
    let own = format!("/tunnel/{}", made.tunnel_id);
    for path in [&own, "/tunnel/unknown"] {
        for wrong in [other.worker_token.as_str(), "rubbish", ""] {
            let refused = server.websocket(path, wrong).await.unwrap_err();
            assert_eq!(refused.0, 401, "{path}");
        }
    }
    // Nor is somebody who is signed in an agent.
    for caller in [
        &server.tokens.admin,
        &server.tokens.operator,
        &server.tokens.viewer,
    ] {
        let (status, body) = server.websocket(&own, caller).await.unwrap_err();
        assert_eq!(
            (status, body.as_str()),
            (401, r#"{"detail":"authentication required"}"#)
        );
    }
    let hub = &server.server.state().hub;
    assert!(!hub.registry().contains(&made.tunnel_id));
    for accepted in [made.worker_token.as_str(), WORKER_TOKEN] {
        let mut socket = server.websocket(&own, accepted).await.unwrap();
        until("the agent is registered", || {
            hub.registry().contains(&made.tunnel_id)
        })
        .await;
        socket.close(None).await.unwrap();
        until("the agent is gone", || {
            !hub.registry().contains(&made.tunnel_id)
        })
        .await;
    }
    let refused = server.websocket("/tunnel/a%20b", WORKER_TOKEN).await;
    assert!(matches!(refused.unwrap_err().0, 401 | 422));
    assert_eq!(server.get(&own, WORKER_TOKEN).await.status, 404);
}

#[tokio::test]
async fn an_expired_token_serves_nothing() {
    let server = TestServer::start(config()).await;
    let made = register(&server).await;
    let tunnels = &server.server.state().tunnels;
    let mut record = tunnels.get_token(&made.tunnel_id).unwrap();
    record.expires_at = 1.0;
    tunnels.put_token(&made.tunnel_id, record);
    let path = format!("/tunnel/{}", made.tunnel_id);
    let refused = server.websocket(&path, &made.worker_token).await;
    assert_eq!(refused.unwrap_err().0, 401);
}

struct Silent;

#[async_trait]
impl WorkerSocket for Silent {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_lease_outlives_a_change_of_agent() {
    let server = TestServer::start(config()).await;
    let hub = &server.server.state().hub;
    let worker = WorkerConn::new(Silent);
    assert!(hub.register_worker("tun", &worker, false).await.is_ok());
    let request = RestHijackRequest {
        owner: "test".to_owned(),
        lease_s: 60,
        hijack_id: "abc".to_owned(),
        acquired_by: Some("/admin1".to_owned()),
    };
    assert!(hub.try_acquire_rest_hijack("tun", request).await.is_ok());
    let _agent = connect(&server, "tun").await;
    until("the agent takes over", || {
        !hub.is_active_worker("tun", &worker)
    })
    .await;
    assert!(hub.check_hijack_valid("tun", "abc"));
}

#[tokio::test]
async fn a_dashboard_lease_lasts_as_long_as_somebody_is_connected() {
    let server = TestServer::start(config()).await;
    let hub = &server.server.state().hub;
    let worker = WorkerConn::new(Silent);
    assert!(hub.register_worker("tun", &worker, false).await.is_ok());
    let (_, browser) = Screen::watch(&server, "tun").await;
    assert!(hub.try_acquire_ws_hijack("tun", &browser).await.is_ok());
    let mut agent = connect(&server, "tun").await;
    until("the agent stands", || !hub.is_active_worker("tun", &worker)).await;
    assert!(hub.check_still_hijacked("tun"));
    agent.close(None).await.unwrap();
    until("the lease ends", || !hub.check_still_hijacked("tun")).await;
}

#[tokio::test]
async fn an_agent_that_was_replaced_is_not_heard() {
    let server = TestServer::start(config()).await;
    let (screen, _) = Screen::watch(&server, "tun").await;
    let mut agent = connect(&server, "tun").await;
    until("connected is told", || {
        !screen.frames("worker_connected").is_empty()
    })
    .await;
    let hub = &server.server.state().hub;
    let worker = WorkerConn::new(Silent);
    assert!(hub.register_worker("tun", &worker, false).await.is_ok());
    // The takeover may close the old connection before this is sent.
    let stale = encode_frame(CHANNEL_DATA, b"STALE", FLAG_DATA);
    let _ = agent.send(Message::Binary(stale.into())).await;
    while let Some(Ok(_)) = within(agent.next()).await {}
    assert_eq!(screen.text(), "");
    // Its end does not end its successor.
    assert!(hub.is_active_worker("tun", &worker));
}

#[tokio::test]
async fn an_agent_that_hangs_up_without_a_word_is_gone() {
    let server = TestServer::start(config()).await;
    let agent = connect(&server, "tun").await;
    drop(agent);
    let hub = &server.server.state().hub;
    until("the agent is gone", || !hub.registry().contains("tun")).await;
}

async fn register(server: &TestServer) -> TunnelInfo {
    let body = object(json!({"tunnel_type": "http", "display_name": "web"}));
    let caller = token("oper1", "operator", json!({}));
    let made = create_tunnel(&server.base_url, &body, &caller, "test");
    made.await.unwrap()
}

/// Sends `request` and returns all there is of the answer.
async fn ask(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    within(stream.read_to_string(&mut answer)).await.unwrap();
    answer
}

/// A web server that answers everything alike and tells what it was asked.
async fn origin() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).await.unwrap_or(0) == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            seen.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).to_lowercase());
            let answer = "HTTP/1.1 200 OK\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\n\
                          Keep-Alive: timeout=5\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi";
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    (port, asked)
}

#[tokio::test]
async fn a_web_server_is_shared_inspected_and_intercepted() {
    let server = TestServer::start(config()).await;
    let made = register(&server).await;
    assert!(made.ws_endpoint.starts_with("ws://"));
    let id = made.tunnel_id.as_str();
    let (screen, _) = Screen::watch(&server, id).await;

    let endpoint = format!("ws://{}/tunnel/{id}", server.address);
    let client = Arc::new(Client::new(&endpoint, &made.worker_token).unwrap());
    client.connect().await.unwrap();
    client.open_terminal(80, 24).await.unwrap();
    let (target, asked) = origin().await;
    let gate = Arc::new(InterceptGate::new(30.0, "forward"));
    let session = InspectSession::new(
        Arc::clone(&client),
        Arc::clone(&gate),
        target,
        ProxyLimits::default(),
        Arc::new(|_: &str| {}),
    );
    let session = Arc::new(session.unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(Arc::clone(&session).serve(listener, async {
        let _ = stopped.await;
    }));

    let request = "GET /one HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n";
    let answer = ask(port, request).await.to_lowercase();
    assert!(answer.starts_with("http/1.1 200"), "{answer}");
    assert_eq!(answer.matches("set-cookie:").count(), 2);
    assert!(!answer.contains("keep-alive: timeout"), "{answer}");
    let forwarded = asked.lock().unwrap().join("");
    assert!(!forwarded.contains("connection:"), "{forwarded}");
    until("the exchange is told", || {
        !screen.frames("http_res").is_empty()
    })
    .await;
    let told = &screen.frames("http_req")[0];
    assert_eq!(
        (&told["url"], &told["_channel"]),
        (&json!("/one"), &json!("http"))
    );
    let events = server.server.state().hub.get_recent_events(id, 100);
    assert!(events.iter().any(|event| event["type"] == "http_req"));

    // Two lengths for one body never reach the origin.
    let before = asked.lock().unwrap().len();
    let smuggled = "POST /two HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\
                    Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n";
    let doubled = "POST /two HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\nContent-Length: 5\r\n\
                   Connection: close\r\n\r\nabcde";
    assert!(!ask(port, doubled).await.starts_with("HTTP/1.1 200"));
    let answer = ask(port, smuggled).await;
    let reached = asked.lock().unwrap()[before..].join("");
    assert!(
        !answer.starts_with("HTTP/1.1 200") || !reached.contains("content-length: 4"),
        "{answer} {reached}"
    );

    // A viewer's switch travels to the agent and its state back.
    let hub = &server.server.state().hub;
    let toggle = object(json!({"type": "http_intercept_toggle", "enabled": true}));
    assert!(hub.send_worker(id, &toggle, None).await);
    until("interception is on", || gate.enabled()).await;
    let asking = tokio::spawn(ask(
        port,
        "GET /held HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    ));
    let held = || {
        let mut requests = screen.frames("http_req").into_iter();
        requests.rfind(|request| request["url"] == "/held")
    };
    until("the request is held", || held().is_some()).await;
    let request = held().unwrap();
    assert_eq!(request["intercepted"], true);
    let drop = json!({"type": "http_action", "id": request["id"], "action": "drop"});
    assert!(hub.send_worker(id, &object(drop), None).await);
    let answer = asking.await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    assert!(!asked.lock().unwrap().join("").contains("/held"));

    let _ = stop.send(());
    within(serving).await.unwrap().unwrap();
    client.close().await;
    server.stop().await;
}

proptest! {
    #[test]
    fn any_message_is_read_without_forging_a_frame(
        channel in 0..5_u8,
        flags in any::<u8>(),
        kind in prop_oneof!["[a-z_]{0,12}", Just("snapshot".to_owned()), Just("open".to_owned())],
        noise in any::<Vec<u8>>(),
    ) {
        let _ = TunnelMessage::parse(&noise, 0.0);
        let body = json!({"type": kind, "cols": noise.len(), "screen": noise}).to_string();
        let message = encode_frame(channel, body.as_bytes(), flags);
        match TunnelMessage::parse(&message, 1.0) {
            TunnelMessage::Http(frame) => {
                prop_assert!(frame["type"].as_str().unwrap().starts_with("http"));
            }
            TunnelMessage::Snapshot(frame) => prop_assert_eq!(&frame["type"], "snapshot"),
            _ => {}
        }
    }
}

/// A tunnel session is running while an agent serves it, as every list of
/// sessions shows.
#[tokio::test]
async fn a_session_runs_while_its_agent_is_there() {
    let server = TestServer::start(config()).await;
    server.add_session("t", None, "public");
    let connected = || {
        let registry = Arc::clone(&server.server.state().registry);
        async move { registry.status("t").await.unwrap().connected }
    };
    let becomes = |wanted: bool| async move {
        within(async {
            while connected().await != wanted {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    };
    assert!(!connected().await);
    let first = connect(&server, "t").await;
    becomes(true).await;
    // Another agent takes over. The end of the first is not the tunnel's.
    let mut first = first;
    let second = connect(&server, "t").await;
    let reason = "another connection of this worker took over".to_owned();
    assert_eq!(close_of(&mut first).await, (4409, reason));
    say_goodbye(first).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(connected().await);
    say_goodbye(second).await;
    becomes(false).await;
    // One without a session is served all the same.
    say_goodbye(connect(&server, "nameless").await).await;
    server.stop().await;
}

async fn say_goodbye(mut socket: Socket) {
    let _ = socket.close(None).await;
    while let Some(Ok(_)) = within(socket.next()).await {}
}

#[tokio::test]
async fn a_late_viewer_gets_only_the_current_tunnels_output() {
    let corpus = server_support::golden("sharescreen");
    assert_eq!(corpus["limit"], 32_768);
    let cases = corpus["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let server = TestServer::start(config()).await;
        let hub = &server.server.state().hub;
        let (observer, _) = Screen::watch(&server, "tun").await;
        let mut agent = connect(&server, "tun").await;
        until("connected", || hub.has_worker_socket("tun")).await;
        for step in case["steps"].as_array().unwrap() {
            let before = hub.get_recent_events("tun", 100).len();
            let mut recorded = false;
            if let Some(text) = step["output"].as_str() {
                let repeats = usize::try_from(step["repeat"].as_u64().unwrap_or(1)).unwrap();
                say(&mut agent, &text.repeat(repeats)).await;
                recorded = !text.is_empty();
            } else if let Some(text) = step["snapshot"].as_str() {
                control(&mut agent, json!({"type":"snapshot", "screen":text})).await;
                recorded = true;
            } else if step["replace"] == true {
                let next = connect(&server, "tun").await;
                close_of(&mut agent).await;
                agent = next;
            } else {
                assert_eq!(step["close"], true);
                agent.close(None).await.unwrap();
                until("closed", || !hub.has_worker_socket("tun")).await;
            }
            if recorded {
                until("one event", || {
                    hub.get_recent_events("tun", 100).len() > before
                })
                .await;
                assert_eq!(hub.get_recent_events("tun", 100).len(), before + 1);
            }
            let viewer = BrowserConn::new(Screen::default());
            let joined = hub
                .register_browser("tun", &viewer, Role::Admin, false)
                .await
                .unwrap();
            let actual = joined.initial_snapshot.map(|frame| frame["screen"].clone());
            assert_eq!(
                actual.as_ref().unwrap_or(&Value::Null),
                &step["screen"],
                "{}",
                case["name"]
            );
        }
        assert_ne!(observer.frames("worker_connected").len(), 0);
        server.stop().await;
    }
}
