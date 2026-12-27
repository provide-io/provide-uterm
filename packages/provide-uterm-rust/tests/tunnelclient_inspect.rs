// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The inspecting reverse proxy over real sockets (the Go port's
//! `inspect_test.go` and `inspecthandler_more_test.go`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod tunnelclient_support;

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use provide_uterm::tunnelclient::*;
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tunnelclient_support::*;

struct Proxy {
    port: u16,
    peer: Peer,
    gate: Arc<InterceptGate>,
    log: Arc<Mutex<Vec<String>>>,
    stop: oneshot::Sender<()>,
    server: tokio::task::JoinHandle<Result<(), InspectError>>,
}

async fn proxy(target_port: u16, intercept: bool, limits: ProxyLimits) -> Proxy {
    let (client, peer) = connected("").await;
    let gate = Arc::new(InterceptGate::new(30.0, "forward"));
    gate.set_enabled(intercept);
    let log = Arc::new(Mutex::new(Vec::new()));
    let sink = log.clone();
    let session = InspectSession::new(
        client,
        gate.clone(),
        target_port,
        limits,
        Arc::new(move |line: &str| sink.lock().expect("log").push(line.to_owned())),
    )
    .expect("session");
    let (listener, port) = listener().await;
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(Arc::new(session).serve(listener, async {
        let _ = stopped.await;
    }));
    Proxy {
        port,
        peer,
        gate,
        log,
        stop,
        server,
    }
}

impl Proxy {
    /// The next inspection event, skipping terminal log frames.
    async fn event(&mut self) -> Value {
        loop {
            let frame = self.peer.frame().await;
            if frame.channel == CHANNEL_HTTP {
                return serde_json::from_slice(&frame.payload).expect("event");
            }
        }
    }

    async fn action(&mut self, msg: Value) {
        let payload = msg.to_string();
        self.peer
            .send_bytes(encode_frame(CHANNEL_HTTP, payload.as_bytes(), FLAG_DATA))
            .await;
    }

    async fn finish(self) {
        let _ = self.stop.send(());
        within(self.server).await.expect("join").expect("serve");
    }
}

const OK: &str = "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\nset-cookie: a=1\r\n\
                  set-cookie: b=2\r\ncontent-length: 12\r\n\r\nhello-origin";

#[tokio::test]
async fn proxies_and_reports_both_directions() {
    let (target, mut seen) = origin(OK).await;
    let mut proxy = proxy(target, false, ProxyLimits::default()).await;
    let port = proxy.port;
    let request = tokio::spawn(async move {
        roundtrip(
            port,
            "GET /ping%20me?x=1 HTTP/1.1\r\nHost: h\r\nAccept-Encoding: gzip\r\n\
             X-A: 1\r\nX-A: 2\r\nConnection: close\r\n\r\n",
        )
        .await
    });

    let sent = proxy.event().await;
    assert_eq!(sent["type"], "http_req");
    assert_eq!(sent["id"], "r1");
    assert_eq!(sent["method"], "GET");
    assert_eq!(sent["url"], "/ping%20me?x=1");
    assert_eq!(sent["headers"]["x-a"], "2");
    assert_eq!(sent["intercepted"], false);
    assert_eq!(sent["body_size"], 0);
    let answered = proxy.event().await;
    assert_eq!(answered["type"], "http_res");
    assert_eq!(answered["status"], 200);
    assert_eq!(answered["status_text"], "OK");
    assert_eq!(answered["headers"]["set-cookie"], "a=1, b=2");
    assert_eq!(answered["body_b64"], "aGVsbG8tb3JpZ2lu");
    assert!(answered["duration_ms"].is_f64());

    let response = request.await.expect("join");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("hello-origin"), "{response}");
    // Both cookies reach the client as separate headers.
    assert_eq!(response.matches("set-cookie:").count(), 2, "{response}");

    let (head, _) = within(seen.recv()).await.expect("origin");
    // The path reaches the target as the client wrote it.
    assert!(head.starts_with("GET /ping%20me?x=1 HTTP/1.1"), "{head}");
    assert!(head.contains("accept-encoding: identity"), "{head}");
    assert!(
        head.contains("x-a: 2") && !head.contains("x-a: 1"),
        "{head}"
    );
    assert!(
        head.contains(&format!("host: 127.0.0.1:{target}")),
        "{head}"
    );
    let lines = proxy.log.lock().expect("log").clone();
    assert!(lines[0].starts_with("\u{2192} GET /ping%20me"), "{lines:?}");
    assert!(
        lines[1].starts_with("\u{2190} 200 GET /ping%20me"),
        "{lines:?}"
    );
    proxy.finish().await;
}

#[tokio::test]
async fn an_escape_in_the_path_does_not_reach_a_terminal() {
    let (target, _seen) = origin(OK).await;
    let mut proxy = proxy(target, false, ProxyLimits::default()).await;
    let port = proxy.port;
    let request = tokio::spawn(async move {
        roundtrip(
            port,
            "GET /%1b]0;pwn%07%3F HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
        )
        .await
    });
    let mut terminal = Vec::new();
    while terminal.len() < 2 {
        let frame = proxy.peer.frame().await;
        if frame.channel == CHANNEL_DATA {
            terminal.push(frame.payload);
        }
    }
    request.await.expect("join");
    for line in terminal {
        let line = String::from_utf8(line).expect("text");
        assert!(line.contains("GET /%1b]0;pwn%07%3F ("), "{line:?}");
    }
    proxy.finish().await;
}

#[tokio::test]
async fn dropped_request_never_reaches_the_target() {
    let (target, mut seen) = origin(OK).await;
    let mut proxy = proxy(target, true, ProxyLimits::default()).await;
    let port = proxy.port;
    let request = tokio::spawn(async move {
        roundtrip(
            port,
            "GET /secret HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
        )
        .await
    });
    let sent = proxy.event().await;
    assert_eq!(sent["intercepted"], true);
    // Bad commands leave the same request pending for the next decision.
    for msg in [
        json!({"type": "http_intercept_toggle"}),
        json!({"type": "http_inspect_toggle", "enabled": 0}),
        json!({"type": "http_action", "id": sent["id"], "action": "other"}),
        json!({"type": "http_action", "id": sent["id"], "action": "modify", "body_b64": "?"}),
    ] {
        proxy.action(msg).await;
    }
    proxy
        .action(json!({"type": "http_action", "id": sent["id"], "action": "drop"}))
        .await;
    let response = request.await.expect("join");
    assert!(response.starts_with("HTTP/1.1 502"), "{response}");
    assert!(response.contains("dropped by interceptor"), "{response}");
    let dropped = proxy.event().await;
    assert_eq!(dropped["status_text"], "Dropped");
    assert_eq!(dropped["duration_ms"], 0);
    assert!(seen.try_recv().is_err());
    proxy.finish().await;
}

#[tokio::test]
async fn modified_request_is_sent_with_safe_headers_and_new_framing() {
    let (target, mut seen) = origin(OK).await;
    let mut proxy = proxy(target, true, ProxyLimits::default()).await;
    let port = proxy.port;
    let post = "POST /m HTTP/1.1\r\nHost: h\r\nContent-Length: 3\r\nX-Keep: k\r\n\
                Connection: close\r\n\r\nold";
    for headers in [
        Some(json!({"X-New": "1.5", "Authorization": "Bearer x"})),
        None,
    ] {
        let request = tokio::spawn(async move { roundtrip(port, post).await });
        let sent = proxy.event().await;
        let mut action = json!({"type": "http_action", "id": sent["id"], "action": "modify",
                                "body_b64": "bmV3LWJvZHk="});
        if let Some(headers) = &headers {
            action["headers"] = headers.clone();
        }
        // Text frames carry bare JSON.
        proxy.peer.send(Message::text(action.to_string())).await;
        assert!(request.await.expect("join").starts_with("HTTP/1.1 200"));
        assert_eq!(proxy.event().await["type"], "http_res");
        let (head, body) = within(seen.recv()).await.expect("origin");
        assert_eq!(body, b"new-body");
        assert!(head.contains("content-length: 8"), "{head}");
        if headers.is_some() {
            assert!(head.contains("x-new: 1.5"), "{head}");
            assert!(!head.contains("authorization") && !head.contains("x-keep"));
        } else {
            assert!(head.contains("x-keep: k"), "{head}");
        }
    }
    proxy.finish().await;
}

#[tokio::test]
async fn toggles_release_waiters_and_broadcast_state() {
    let (target, _seen) = origin(OK).await;
    let mut proxy = proxy(target, true, ProxyLimits::default()).await;
    let port = proxy.port;
    let request = tokio::spawn(async move {
        roundtrip(
            port,
            "GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
        )
        .await
    });
    assert_eq!(proxy.event().await["type"], "http_req");
    // Truthiness, as the reference's bool() reads it: an empty string is off.
    proxy
        .action(json!({"type": "http_inspect_toggle", "enabled": false}))
        .await;
    let state = proxy.event().await;
    assert_eq!(
        state,
        json!({"type": "http_intercept_state", "enabled": false, "inspect_enabled": false,
               "timeout_s": 30.0, "timeout_action": "forward"})
    );
    assert!(request.await.expect("join").starts_with("HTTP/1.1 200"));
    assert_eq!(proxy.gate.pending_count(), 0);

    proxy
        .action(json!({"type": "http_inspect_toggle", "enabled": true}))
        .await;
    assert_eq!(proxy.event().await["inspect_enabled"], true);
    proxy
        .action(json!({"type": "http_intercept_toggle", "enabled": true}))
        .await;
    assert_eq!(proxy.event().await["enabled"], true);
    proxy
        .action(json!({"type": "http_intercept_toggle", "enabled": false}))
        .await;
    assert_eq!(proxy.event().await["enabled"], false);
    proxy
        .action(json!({"type": "http_action", "id": "nobody", "action": "drop"}))
        .await;
    proxy.finish().await;
}

#[tokio::test]
async fn upstream_failures_and_limits() {
    let (dead, dead_port) = listener().await;
    drop(dead);
    let mut proxy = proxy(dead_port, false, ProxyLimits::default()).await;
    let response = roundtrip(
        proxy.port,
        "GET /x HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 502"), "{response}");
    assert!(response.contains("Bad Gateway"), "{response}");
    assert_eq!(proxy.event().await["type"], "http_req");
    let star = roundtrip(
        proxy.port,
        "OPTIONS * HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(star.starts_with("HTTP/1.1 400"), "{star}");
    proxy.finish().await;

    let (target, _seen) = origin(OK).await;
    let small = ProxyLimits {
        max_body_bytes: 4,
        ..ProxyLimits::default()
    };
    let proxy = self::proxy(target, false, small).await;
    let too_big = roundtrip(
        proxy.port,
        "POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nConnection: close\r\n\r\nabcde",
    )
    .await;
    assert!(too_big.starts_with("HTTP/1.1 413"), "{too_big}");
    let big_answer = roundtrip(
        proxy.port,
        "GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(
        big_answer.contains("response body too large"),
        "{big_answer}"
    );
    proxy.finish().await;
}

#[tokio::test]
async fn redirects_are_passed_through_and_head_keeps_its_length() {
    let (target, _seen) =
        origin("HTTP/1.1 302 Found\r\nlocation: http://elsewhere/\r\ncontent-length: 7\r\n\r\n")
            .await;
    let proxy = proxy(target, false, ProxyLimits::default()).await;
    let response = roundtrip(
        proxy.port,
        "HEAD / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 302"), "{response}");
    assert!(
        response.contains("location: http://elsewhere/"),
        "{response}"
    );
    assert!(response.contains("content-length: 7"), "{response}");
    proxy.finish().await;
}

/// The reference's rows, each sent by a real target. hyper groups lines by name
/// and counts the body itself, neither of which changes what they say.
#[tokio::test]
async fn response_headers_golden() {
    let golden = include_str!("../../provide-uterm-ts/testdata/security_inspect_golden.json");
    let golden: Value = serde_json::from_str(golden).expect("golden");
    let rows = golden["response_headers"].as_array().expect("rows");
    assert_eq!(rows.len(), 6);
    let lines = |key: &Value| -> Vec<(String, String)> {
        let pairs = key.as_array().expect("lines").iter();
        pairs
            .map(|pair| {
                let text = |i: usize| pair[i].as_str().expect("text").to_owned();
                (text(0).to_lowercase(), text(1))
            })
            .collect()
    };
    for row in rows {
        let mut answer = b"HTTP/1.1 200 OK\r\n".to_vec();
        for (name, value) in lines(&row["headers"]) {
            answer.extend(format!("{name}: {value}\r\n").into_bytes());
        }
        answer.extend(b"\r\n");
        match row["name"].as_str().expect("name") {
            "an encoded body" => {
                let mut gzip = flate2::GzBuilder::new()
                    .filename("sample")
                    .write(Vec::new(), flate2::Compression::best());
                gzip.write_all(b"ok").expect("gzip");
                let body = gzip.finish().expect("gzip");
                assert_eq!(body.len(), 29);
                answer.extend(body);
            }
            "a chunked body" => answer.extend(b"2\r\nok\r\n0\r\n\r\n"),
            _ => answer.extend(b"ok"),
        }
        let (target, _seen) = origin(answer).await;
        let proxy = proxy(target, false, ProxyLimits::default()).await;
        let request = "GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n";
        let response = roundtrip(proxy.port, request).await;
        let (head, body) = response.split_once("\r\n\r\n").expect("response");
        assert_eq!(body, "ok", "{response}");
        let mut got: Vec<(String, String)> = head
            .lines()
            .skip(1)
            .map(|line| line.split_once(": ").expect("header"))
            .map(|(name, value)| (name.to_lowercase(), value.to_owned()))
            .filter(|(name, _)| name != "date" && name != "connection")
            .collect();
        let mut want = lines(&row["forwarded"]);
        let length = ("content-length".to_owned(), "2".to_owned());
        if !want.contains(&length) {
            want.push(length);
        }
        // Stable: lines of one name keep their order.
        got.sort_by(|a, b| a.0.cmp(&b.0));
        want.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got, want, "{}", row["name"]);
        proxy.finish().await;
    }
}

#[test]
fn actions_have_the_same_shape_in_both_encodings() {
    let raw = std::fs::read_to_string("../../spec/inspect_actions.json").expect("action corpus");
    let rows: Vec<Value> = serde_json::from_str(&raw).expect("action rows");
    assert_eq!(rows.len(), 46);
    for row in rows {
        let text = row["text"].as_str().expect("text").as_bytes();
        let frame = encode_frame(CHANNEL_HTTP, text, FLAG_DATA);
        for (is_text, data) in [(true, text), (false, frame.as_slice())] {
            let accepted = decode_action_message(is_text, data).is_some();
            assert_eq!(accepted, row["accept"], "text={is_text} {row}");
        }
    }
}

#[tokio::test]
async fn action_messages_and_parameters() {
    let frame = |channel, body: &[u8]| encode_frame(channel, body, FLAG_DATA);
    let action = br#"{"type":"http_action","id":"r1","action":"forward"}"#;
    assert!(decode_action_message(false, &frame(CHANNEL_HTTP, action)).is_some());
    assert!(decode_action_message(false, &frame(CHANNEL_DATA, action)).is_none());
    assert!(decode_action_message(false, &frame(CHANNEL_HTTP, b"[1]")).is_none());
    assert!(decode_action_message(false, &frame(CHANNEL_HTTP, b"{")).is_none());
    assert!(decode_action_message(false, &frame(CHANNEL_HTTP, b"")).is_none());
    assert!(decode_action_message(true, action).is_some());
    assert!(decode_action_message(true, br#"{"type":"other"}"#).is_none());
    assert!(decode_action_message(true, b"\xff").is_none());
    let invalid = b"{\"type\":\"http_action\",\"id\":\"\xff\"}";
    assert!(decode_action_message(false, &frame(CHANNEL_HTTP, invalid)).is_none());

    let (client, _peer) = connected("").await;
    let gate = Arc::new(InterceptGate::new(1.0, "drop"));
    let log: LogSink = Arc::new(|_| {});
    let new =
        |port, limits| InspectSession::new(client.clone(), gate.clone(), port, limits, log.clone());
    assert!(matches!(
        new(0, ProxyLimits::default()),
        Err(InspectError::InvalidPort)
    ));
    let none = ProxyLimits {
        max_connections: 0,
        ..ProxyLimits::default()
    };
    assert!(matches!(new(1, none), Err(InspectError::InvalidLimit(_))));
}

/// RFC 9110 §7.6.1: what is about one connection ends with it, in both
/// directions, and so does whatever `Connection` names.
#[tokio::test]
async fn headers_of_one_connection_stay_on_it() {
    let answer = "HTTP/1.1 200 OK\r\nconnection: x-upstream-hop\r\nconnection: X-Second\r\n\
                  x-upstream-hop: 1\r\nx-second: 1\r\nkeep-alive: timeout=5\r\nupgrade: h2c\r\n\
                  proxy-authenticate: Basic\r\ntrailer: x-t\r\nx-kept: 1\r\n\
                  content-length: 2\r\n\r\nok";
    let (target, mut seen) = origin(answer).await;
    let proxy = proxy(target, false, ProxyLimits::default()).await;
    let response = roundtrip(
        proxy.port,
        "GET / HTTP/1.1\r\nHost: h\r\nConnection: close, X-Client-Hop\r\n\
         Connection: x-other\r\nX-Client-Hop: 1\r\nX-Other: 1\r\nTE: trailers\r\n\
         Keep-Alive: timeout=5\r\nProxy-Connection: keep-alive\r\nUpgrade: h2c\r\n\
         Proxy-Authorization: Basic eDp5\r\nTrailer: x-t\r\nX-Kept: 1\r\n\r\n",
    )
    .await
    .to_ascii_lowercase();
    let (head, _) = within(seen.recv()).await.expect("origin");
    let head = head.to_ascii_lowercase();
    assert!(head.contains("\r\nx-kept: 1"), "{head}");
    for name in [
        "x-client-hop",
        "x-other",
        "te",
        "keep-alive",
        "proxy-connection",
        "upgrade",
        "proxy-authorization",
        "trailer",
    ] {
        assert!(!head.contains(&format!("\r\n{name}:")), "{name}: {head}");
    }
    assert!(response.contains("\r\nx-kept: 1"), "{response}");
    for name in [
        "x-upstream-hop",
        "x-second",
        "keep-alive",
        "upgrade",
        "proxy-authenticate",
        "trailer",
    ] {
        assert!(
            !response.contains(&format!("\r\n{name}:")),
            "{name}: {response}"
        );
    }
    proxy.finish().await;
}

/// A client may say that it is done sending as soon as its request is out, as
/// `nc -N` does, and still wants the answer.
#[tokio::test]
async fn a_client_that_stops_sending_gets_its_answer() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    // The target takes its time, so the end is noticed while it is asked.
    let (target_listener, target) = listener().await;
    let slow = tokio::spawn(async move {
        let (mut stream, _) = target_listener.accept().await.expect("accept");
        let mut request = [0; 1024];
        let _ = stream.read(&mut request).await.expect("read");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        stream.write_all(OK.as_bytes()).await.expect("write");
    });
    let proxy = proxy(target, false, ProxyLimits::default()).await;
    let mut client = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
        .await
        .expect("connect");
    let request = b"GET / HTTP/1.1\r\nHost: h\r\n\r\n";
    client.write_all(request).await.expect("write");
    client.shutdown().await.expect("half-close");
    let mut response = String::new();
    let read = within(client.read_to_string(&mut response)).await;
    assert!(
        read.is_ok() && response.ends_with("hello-origin"),
        "{read:?} {response:?}"
    );
    slow.await.expect("target");
    proxy.finish().await;
}
