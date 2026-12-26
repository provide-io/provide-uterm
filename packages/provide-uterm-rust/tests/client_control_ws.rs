// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The control-channel client against the `CPython` corpus recorded by
//! `gen_controlws_golden.py`, over real loopback sockets.

#![cfg(test)]

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use proptest::prelude::*;
use provide_uterm::client::{
    encode_logical_frame, ControlWsClient, ControlWsError, DialOptions, HeaderMap,
    LogicalFrameDecoder, WsConnectError, WsRole,
};
use provide_uterm::controlchannel::{encode_control_frame, encode_terminal_data, ProtocolError};
use serde_json::{json, Map, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message};
use tokio_tungstenite::{accept_async, accept_hdr_async, client_async, WebSocketStream};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/controlws_golden.json"
);
const WAIT: Duration = Duration::from_secs(5);

fn golden(section: &str, count: usize) -> Vec<Value> {
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap();
    let cases = corpus[section].as_array().unwrap().clone();
    assert_eq!(cases.len(), count);
    cases
}

fn role(case: &Value) -> WsRole {
    match case["role"].as_str().unwrap() {
        "browser" => WsRole::Browser,
        "worker" => WsRole::Worker,
        other => panic!("role {other:?}"),
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

#[test]
fn encoding_matches_the_reference() {
    for case in golden("encoded", 13) {
        let encoded = encode_logical_frame(&object(case["payload"].clone())).unwrap();
        assert_eq!(encoded, case["encoded"], "{}", case["name"]);
    }
}

#[test]
fn decoding_matches_the_reference() {
    for case in golden("decoded", 12) {
        let mut decoder = LogicalFrameDecoder::new(role(&case));
        let mut frames = Vec::new();
        for chunk in case["chunks"].as_array().unwrap() {
            frames.extend(decoder.feed(chunk.as_str().unwrap()).unwrap());
        }
        frames.extend(decoder.finish().unwrap());
        let frames: Vec<Value> = frames.into_iter().map(Value::Object).collect();
        assert_eq!(Value::from(frames), case["frames"], "{}", case["name"]);
    }
}

#[test]
fn only_text_and_numbers_are_terminal_data() {
    for data in [json!(null), json!(true), json!({"a": 1}), json!([1])] {
        let frame = object(json!({"type": "input", "data": data}));
        assert_eq!(
            encode_logical_frame(&frame),
            Err(ControlWsError::InvalidData)
        );
    }
}

#[test]
fn a_broken_or_cut_off_stream_is_an_error() {
    let mut decoder = LogicalFrameDecoder::new(WsRole::Browser);
    assert_eq!(decoder.feed("\u{10}X"), Err(ProtocolError::InvalidPrefix));
    decoder.feed("data\u{10}").unwrap();
    assert_eq!(decoder.finish(), Err(ProtocolError::Truncated));
}

/// An in-memory client with the far end of its socket.
async fn pair(
    role: WsRole,
) -> (
    ControlWsClient<tokio::io::DuplexStream>,
    WebSocketStream<tokio::io::DuplexStream>,
) {
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (client, server) = tokio::join!(client_async("ws://h/", near), accept_async(far));
    (
        ControlWsClient::from_stream(client.unwrap().0, role),
        server.unwrap(),
    )
}

#[tokio::test(start_paused = true)]
async fn a_server_that_does_not_answer_is_gone() {
    let (client, _server) = pair(WsRole::Browser).await;
    let begun = tokio::time::Instant::now();
    let error = client.recv_frame().await.unwrap_err();
    assert_eq!(error.to_string(), "IO error: keepalive ping timeout");
    assert_eq!(begun.elapsed().as_secs(), 40);
}

#[tokio::test]
async fn sending_matches_the_reference() {
    for case in golden("sent", 9) {
        let name = case["name"].as_str().unwrap();
        let (client, mut server) = pair(WsRole::Browser).await;
        let result = match &case["value"] {
            Value::Object(map) => client.send_frame(map).await,
            Value::String(text) if case["is_bytes"] == true => {
                client.send_bytes(text.bytes().collect()).await
            }
            Value::String(text) => client.send(text).await,
            // A bare number is not something the typed API can be handed.
            _ => continue,
        };
        if case["error"].is_null() {
            result.unwrap();
            let sent = server.next().await.unwrap().unwrap();
            assert_eq!(sent.is_binary(), case["is_bytes"] == true, "{name}");
            assert_eq!(sent.to_text().unwrap(), case["sent"][0], "{name}");
        } else {
            let message = result.unwrap_err().to_string();
            assert_eq!(message, case["message"], "{name}");
        }
    }
}

#[tokio::test]
async fn receiving_matches_the_reference() {
    for case in golden("received", 4) {
        let name = case["name"].as_str().unwrap();
        let (client, mut server) = pair(role(&case)).await;
        let Some(frames) = case.get("frames") else {
            server.send(Message::binary(vec![1, 2])).await.unwrap();
            assert_eq!(
                client.recv_frame().await,
                Err(ControlWsError::UnexpectedBinary)
            );
            continue;
        };
        for chunk in case["chunks"].as_array().unwrap() {
            server
                .send(Message::text(chunk.as_str().unwrap()))
                .await
                .unwrap();
        }
        for want in frames.as_array().unwrap() {
            assert_eq!(
                Value::Object(client.receive_json().await.unwrap()),
                *want,
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn bare_json_objects_are_refused_however_they_are_spelled() {
    let (client, _server) = pair(WsRole::Worker).await;
    for text in ["{}", " \n{\"a\": 1} ", r#"{"a":"\ud800"}"#] {
        assert_eq!(
            client.send(text).await,
            Err(ControlWsError::BareJson),
            "{text}"
        );
    }
    client.send("not-json-{{{{").await.unwrap();
    client.send("{\"a\":").await.unwrap();
}

#[tokio::test]
async fn receiving_survives_a_timeout_and_a_ping() {
    let (client, mut server) = pair(WsRole::Browser).await;
    let frame = encode_control_frame(&object(json!({"type": "hello"})));
    let (head, tail) = frame.split_at(6);
    server.send(Message::text(head)).await.unwrap();
    server.send(Message::Ping(Vec::new().into())).await.unwrap();
    let wait = Duration::from_millis(20);
    assert_eq!(
        client.recv_frame_timeout(wait).await,
        Err(ControlWsError::Timeout)
    );
    server.send(Message::text(tail)).await.unwrap();
    assert_eq!(client.recv_frame().await.unwrap()["type"], "hello");
}

#[tokio::test]
async fn one_task_sends_while_another_receives() {
    let (client, mut server) = pair(WsRole::Browser).await;
    let echo = async {
        let message = server.next().await.unwrap().unwrap();
        server.send(message).await.unwrap();
    };
    let input = object(json!({"type": "input", "data": "ls\n"}));
    let (received, sent, ()) = tokio::join!(client.recv_frame(), client.send_json(&input), echo);
    sent.unwrap();
    assert_eq!(received.unwrap()["data"], "ls\n");
}

#[tokio::test]
async fn a_broken_frame_and_a_close_are_typed_errors() {
    let (client, mut server) = pair(WsRole::Browser).await;
    server.send(Message::text("\u{10}X")).await.unwrap();
    assert_eq!(
        client.recv_frame().await,
        Err(ControlWsError::Protocol(ProtocolError::InvalidPrefix))
    );
    let frame = CloseFrame {
        code: 1008.into(),
        reason: "authentication required".into(),
    };
    server.close(Some(frame)).await.unwrap();
    assert_eq!(
        client.recv_frame().await,
        Err(ControlWsError::Closed {
            code: Some(1008),
            reason: "authentication required".into()
        })
    );
    // Closing what is already closed is not a failure.
    client.close(1000, "").await.unwrap();
}

/// The reference's `connect_async_ws` regression: close with frames still
/// queued must not wait out the close timeout.
#[tokio::test]
async fn closing_with_unread_frames_is_prompt() {
    let (client, mut server) = pair(WsRole::Browser).await;
    let peer = tokio::spawn(async move {
        for _ in 0..200 {
            server.feed(Message::text("x".repeat(1024))).await.unwrap();
        }
        server.flush().await.unwrap();
        while let Some(Ok(_)) = server.next().await {}
    });
    client.recv_frame().await.unwrap();
    tokio::time::timeout(WAIT, client.close(1000, "bye"))
        .await
        .expect("close waited on unread frames")
        .unwrap();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_unsendable_close_is_refused() {
    let (client, _server) = pair(WsRole::Browser).await;
    for code in [0, 999, 1005, 1006, 1015, 5000] {
        assert!(client.close(code, "").await.is_err(), "{code}");
    }
    assert!(client.close(1000, &"x".repeat(124)).await.is_err());
}

/// Accepts one connection; returns the URL and the accepted socket, with the
/// `Authorization` header it carried.
async fn listen() -> (
    String,
    tokio::task::JoinHandle<(WebSocketStream<TcpStream>, String)>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("ws://{}", listener.local_addr().unwrap());
    let accepted = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut auth = String::new();
        #[allow(clippy::result_large_err)] // the callback's signature is tungstenite's.
        let check = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
            if let Some(value) = request.headers().get("authorization") {
                value.to_str().unwrap().clone_into(&mut auth);
            }
            Ok(response)
        };
        let socket = accept_hdr_async(socket, check).await.unwrap();
        (socket, auth)
    });
    (base, accepted)
}

#[tokio::test]
async fn connecting_infers_the_role_and_sends_the_headers() {
    let browser = Some(WsRole::Browser);
    for (path, override_role, want) in [
        ("/ws/worker/x/term", None, "input"),
        ("/ws/browser/x/term", None, "term"),
        ("/ws/worker/x/term", browser, "term"),
    ] {
        let (base, accepted) = listen().await;
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer t".parse().unwrap());
        let options = DialOptions {
            role: override_role,
            headers,
            ..DialOptions::default()
        };
        let client = ControlWsClient::connect(&format!("{base}{path}"), &options)
            .await
            .unwrap();
        let (mut server, auth) = accepted.await.unwrap();
        assert_eq!(auth, "Bearer t");
        server.send(Message::text("x")).await.unwrap();
        assert_eq!(client.recv_frame().await.unwrap()["type"], want, "{path}");
        assert!(!format!("{client:?}{options:?}").is_empty());
    }
}

#[tokio::test]
async fn a_message_past_the_limit_ends_the_connection() {
    let (base, accepted) = listen().await;
    let options = DialOptions {
        max_message_bytes: 16,
        ..DialOptions::default()
    };
    let client = ControlWsClient::connect(&base, &options).await.unwrap();
    let (mut server, _) = accepted.await.unwrap();
    server.send(Message::text("x".repeat(17))).await.unwrap();
    assert!(matches!(
        client.recv_frame().await,
        Err(ControlWsError::Transport(_))
    ));
}

#[tokio::test]
async fn unusable_dials_are_typed_errors() {
    let options = DialOptions::default();
    for url in [
        "",
        "http://h/",
        "ws://",
        "ws://user:s3cret@h/", // pragma: allowlist secret
        "ws://h/#f",
        "ws://h /",
    ] {
        let error = ControlWsClient::connect(url, &options).await.unwrap_err();
        assert!(
            matches!(
                error,
                ControlWsError::Connect(WsConnectError::InvalidUrl(_))
            ),
            "{url}"
        );
        assert!(!error.to_string().contains("s3cret"));
    }
    let zero = DialOptions {
        open_timeout: Duration::ZERO,
        ..DialOptions::default()
    };
    let unbounded = DialOptions {
        max_message_bytes: usize::MAX,
        ..DialOptions::default()
    };
    for options in [zero, unbounded] {
        assert!(matches!(
            ControlWsClient::connect("ws://h/", &options).await,
            Err(ControlWsError::InvalidParameter(_))
        ));
    }
    let mut forged = DialOptions::default();
    forged.headers.insert("host", "evil".parse().unwrap());
    assert!(matches!(
        ControlWsClient::connect("ws://h/", &forged).await,
        Err(ControlWsError::Connect(WsConnectError::ReservedHeader(_)))
    ));
}

#[tokio::test]
async fn a_silent_server_a_refusal_and_a_closed_port_all_fail_the_dial() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    let options = DialOptions {
        open_timeout: Duration::from_millis(50),
        ..DialOptions::default()
    };
    // The kernel accepts, nobody answers the upgrade.
    assert!(matches!(
        ControlWsClient::connect(&url, &options).await,
        Err(ControlWsError::Connect(WsConnectError::Timeout))
    ));
    drop(listener);
    assert!(matches!(
        ControlWsClient::connect(&url, &DialOptions::default()).await,
        Err(ControlWsError::Connect(WsConnectError::Failed(_)))
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)] // the callback's signature is tungstenite's.
        let refuse = |_: &Request, _: Response| -> Result<Response, ErrorResponse> {
            let mut response = ErrorResponse::new(None);
            *response.status_mut() = 403.try_into().unwrap();
            Err(response)
        };
        assert!(accept_hdr_async(socket, refuse).await.is_err());
    });
    assert!(matches!(
        ControlWsClient::connect(&url, &DialOptions::default()).await,
        Err(ControlWsError::Connect(WsConnectError::Refused {
            status: 403,
            ..
        }))
    ));
}

proptest! {
    #[test]
    fn terminal_data_round_trips(data in any::<String>(), browser in any::<bool>()) {
        let role = if browser { WsRole::Browser } else { WsRole::Worker };
        let frame = object(json!({"type": role.data_type(), "data": data}));
        let mut decoder = LogicalFrameDecoder::new(role);
        let encoded = encode_logical_frame(&frame).unwrap();
        prop_assert_eq!(&encoded, &encode_terminal_data(&data));
        let frames = decoder.feed(&encoded).unwrap();
        if data.is_empty() {
            prop_assert!(frames.is_empty());
        } else {
            prop_assert_eq!(frames, vec![frame]);
        }
        prop_assert!(decoder.finish().unwrap().is_empty());
    }

    #[test]
    fn decoding_any_text_never_panics(chunks in prop::collection::vec(any::<String>(), 0..6)) {
        let mut decoder = LogicalFrameDecoder::new(WsRole::Browser);
        for chunk in &chunks {
            let _ = decoder.feed(chunk);
        }
        let _ = decoder.finish();
    }
}
