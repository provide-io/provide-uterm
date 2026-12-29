// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The WebSocket transport: the `CPython` corpus and the Go port's live tests,
//! against an in-test tokio-tungstenite server.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use provide_uterm::connectors::ConnectorError;
use provide_uterm::transports::*;
use rustls::pki_types::PrivatePkcs8KeyDer;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::{frame::coding::CloseCode, CloseFrame};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const SOON: Duration = Duration::from_secs(10);

type Peer = WebSocketStream<TcpStream>;

fn corpus() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/ws_transport_golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect(path)).expect(path)
}

fn cases<'a>(doc: &'a Value, section: &str, want: usize) -> &'a [Value] {
    let cases = doc[section].as_array().unwrap();
    assert_eq!(cases.len(), want, "{section}");
    cases
}

fn bytes(value: &Value) -> Vec<u8> {
    let items = value.as_array().unwrap().iter();
    items
        .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
        .collect()
}

async fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

fn at(port: u16) -> ConnectOptions {
    ConnectOptions {
        timeout: SOON,
        ws: WsOptions {
            url: Some(format!("ws://127.0.0.1:{port}/ws?token=hunter2")),
            ..WsOptions::default()
        },
        ..ConnectOptions::default()
    }
}

/// A transport and the server's end of its connection.
async fn connected(change: impl FnOnce(&mut ConnectOptions)) -> (WebSocketTransport, Peer) {
    let (listener, port) = listen().await;
    let mut options = at(port);
    change(&mut options);
    let transport = WebSocketTransport::new();
    // The URL wins, so host and port are not even looked at.
    let (connect, peer) = tokio::join!(transport.connect("", 0, &options), async {
        let (stream, _) = listener.accept().await.unwrap();
        tokio_tungstenite::accept_async(stream).await.unwrap()
    });
    connect.unwrap();
    assert!(transport.is_connected());
    (transport, peer)
}

fn closed(error: TransportError) -> TransportClosedError {
    match error {
        TransportError::Closed(closed) => closed,
        other => panic!("want a close, got {other:?}"),
    }
}

async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, future).await.expect("timed out")
}

#[tokio::test]
async fn text_and_binary_messages_replay_the_corpus() {
    let doc = corpus();
    assert_eq!(doc["default_text_frame_encoding"], "latin-1");
    assert_eq!(TextEncoding::default(), TextEncoding::Latin1);
    let (latin1, mut latin1_peer) = connected(|_| {}).await;
    let (utf8, mut utf8_peer) = connected(|o| o.ws.text_encoding = TextEncoding::Utf8).await;
    for case in cases(&doc, "receives", 6) {
        let message = match case["message"].as_str() {
            Some(text) => Message::text(text),
            None => Message::binary(bytes(&case["message"])),
        };
        for (transport, peer, encoding) in [
            (&latin1, &mut latin1_peer, "latin-1"),
            (&utf8, &mut utf8_peer, "utf-8"),
        ] {
            peer.send(message.clone()).await.unwrap();
            let got = transport.receive(1, SOON).await.unwrap();
            assert_eq!(got, bytes(&case[encoding]), "{} {encoding}", case["name"]);
        }
    }
    for case in cases(&doc, "sends", 6) {
        latin1.send(&bytes(&case["bytes"])).await.unwrap();
        let got = soon(latin1_peer.next()).await.unwrap().unwrap();
        assert_eq!(
            got,
            Message::text(case["text"].as_str().unwrap()),
            "{}",
            case["name"]
        );
    }
}

#[tokio::test]
async fn binary_mode_sends_the_bytes_untouched() {
    let (transport, mut peer) = connected(|o| o.ws.send_binary = true).await;
    transport.send(b"\xff\x00").await.unwrap();
    let got = soon(peer.next()).await.unwrap().unwrap();
    assert_eq!(got, Message::binary(&b"\xff\x00"[..]));
}

#[test]
fn the_url_is_built_as_in_the_reference() {
    // The inputs of the generator, which the corpus records as the outcome.
    for case in cases(&corpus(), "connects", 8) {
        let want = case["url"].as_str().unwrap();
        let (host, port, url) = match case["name"].as_str().unwrap() {
            "host and port" => ("bbs.example.org", 2323, None),
            "explicit url wins" => ("bbs.example.org", 2323, Some("ws://localhost:8080/ws")),
            "empty url falls back" => ("bbs.example.org", 2323, Some("")),
            _ => ("h", 1, None),
        };
        let options = WsOptions {
            url: url.map(str::to_owned),
            ..WsOptions::default()
        };
        assert_eq!(options.target_url(host, port), want, "{}", case["name"]);
    }
}

#[tokio::test]
async fn failures_read_as_in_the_reference() {
    let doc = corpus();
    let failures = &doc["failures"];
    let transport = WebSocketTransport::new();
    let error = transport.send(b"x").await.unwrap_err();
    assert_eq!(
        error.to_string(),
        failures["send_not_connected"].as_str().unwrap()
    );
    let error = transport.receive(1, SOON).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        failures["receive_not_connected"].as_str().unwrap()
    );
    transport.disconnect().await.unwrap();
    transport.disconnect().await.unwrap();

    let (transport, peer) = connected(|_| {}).await;
    let quiet = transport.receive(1, Duration::from_millis(20)).await;
    assert_eq!(quiet.unwrap(), b"");
    assert!(transport.is_connected(), "a timeout is not a close");
    assert_eq!(transport.peer_ip(), Some(Ipv4Addr::LOCALHOST.into()));
    drop(peer);
    let error = transport.receive(1, SOON).await.unwrap_err();
    let want = &failures["receive_closed"]["message"];
    assert_eq!(error.to_string(), want.as_str().unwrap());
    assert!(!transport.is_connected());

    // A failed connect leaves neither the old connection nor a new one.
    let (transport, _peer) = connected(|_| {}).await;
    let (listener, port) = listen().await;
    drop(listener);
    let error = transport.connect("", 0, &at(port)).await.unwrap_err();
    // Neither the query string nor the token in it.
    assert_eq!(
        error.to_string(),
        format!("Failed to connect to ws://127.0.0.1:{port}/ws")
    );
    let error = transport.send(b"x").await.unwrap_err();
    assert!(matches!(error, TransportError::NotConnected));
    assert_eq!(transport.peer_ip(), None);
}

#[tokio::test]
async fn the_connect_failure_names_the_default_url() {
    let want = &corpus()["connect_failure"]["message"];
    let want = want.as_str().unwrap().strip_suffix("down.example.org:2323");
    let (listener, port) = listen().await;
    drop(listener);
    let transport = WebSocketTransport::new();
    let options = ConnectOptions::default();
    let error = transport
        .connect("127.0.0.1", port, &options)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("{}127.0.0.1:{port}", want.unwrap())
    );
}

async fn close(peer: &mut Peer, code: u16, reason: &'static str) {
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    };
    peer.close(Some(frame)).await.unwrap();
}

#[tokio::test]
async fn the_servers_close_is_reported() {
    let (transport, mut peer) = connected(|_| {}).await;
    peer.send(Message::text("last")).await.unwrap();
    close(&mut peer, 1001, "going away").await;
    assert_eq!(transport.receive(1, SOON).await.unwrap(), b"last");
    let error = closed(transport.receive(1, SOON).await.unwrap_err());
    assert_eq!(
        error.close.summary(),
        "remote close 1001 going away (received close frame 1001)"
    );
    // The closing handshake completes.
    while let Some(Ok(message)) = soon(peer.next()).await {
        assert!(message.is_close());
    }
}

/// A server that went without a word is noticed after forty seconds.
#[tokio::test]
async fn a_server_that_does_not_answer_is_gone() {
    let (transport, mut peer) = connected(|_| {}).await;
    tokio::time::pause();
    let received = transport.receive(1, Duration::from_secs(45)).await;
    let error = closed(received.unwrap_err());
    assert_eq!(
        error.close.summary(),
        "local close 1011 keepalive ping timeout (keepalive ping timeout)"
    );
    assert!(peer.next().await.unwrap().unwrap().is_ping());
    let Message::Close(Some(close)) = peer.next().await.unwrap().unwrap() else {
        panic!("not closed");
    };
    assert_eq!(u16::from(close.code), 1011);
}

#[tokio::test]
async fn a_send_after_the_servers_close_reports_it() {
    let (transport, mut peer) = connected(|_| {}).await;
    close(&mut peer, 1001, "going away").await;
    // Nobody receives; the reader notices on its own.
    soon(async {
        while transport.is_connected() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let error = closed(transport.send(b"x").await.unwrap_err());
    assert_eq!(error.close.initiator, CloseInitiator::Remote);
    assert_eq!(error.close.code, Some(1001));
}

#[tokio::test]
async fn what_the_server_said_last_outlives_a_failed_send() {
    let (transport, mut peer) = connected(|_| {}).await;
    peer.send(Message::text("last words")).await.unwrap();
    close(&mut peer, 1001, "going away").await;
    soon(async {
        while transport.is_connected() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    for _ in 0..2 {
        transport.send(b"x").await.unwrap_err();
    }
    assert_eq!(transport.receive(1, SOON).await.unwrap(), b"last words");
    let error = closed(transport.receive(1, SOON).await.unwrap_err());
    assert_eq!(error.close.code, Some(1001));
}

#[tokio::test]
async fn a_disconnect_is_a_local_close_even_with_a_message_undelivered() {
    let (transport, mut peer) = connected(|_| {}).await;
    for _ in 0..3 {
        // The third of these parks the reader.
        peer.send(Message::text("unread")).await.unwrap();
    }
    let (received, disconnected) = tokio::join!(
        async {
            loop {
                if let Err(error) = transport.receive(1, SOON).await {
                    return closed(error).close;
                }
            }
        },
        async {
            tokio::task::yield_now().await;
            transport.disconnect().await
        }
    );
    disconnected.unwrap();
    assert_eq!(received.initiator, CloseInitiator::Local);
    assert_eq!(received.code, Some(1000));
    let Some(Ok(Message::Close(Some(frame)))) = soon(peer.next()).await else {
        panic!("the peer was not told");
    };
    assert_eq!(u16::from(frame.code), 1000);
}

#[tokio::test]
async fn an_oversized_message_closes_the_connection() {
    let (transport, mut peer) = connected(|o| o.ws.max_message_bytes = 10).await;
    peer.send(Message::text("0123456789")).await.unwrap();
    assert_eq!(transport.receive(1, SOON).await.unwrap(), b"0123456789");
    peer.send(Message::text("0123456789a")).await.unwrap();
    let error = closed(transport.receive(1, SOON).await.unwrap_err());
    assert_eq!(error.close.initiator, CloseInitiator::Local);
    assert_eq!(error.close.code, Some(1009));
    let Some(Ok(Message::Close(Some(frame)))) = soon(peer.next()).await else {
        panic!("the peer was not told");
    };
    assert_eq!(u16::from(frame.code), 1009);
}

/// Frames no conforming server sends, written straight to the socket.
#[tokio::test]
async fn a_protocol_violation_closes_the_connection() {
    for (frame, code) in [
        (&b"\xff\x00"[..], 1002),     // reserved bits
        (b"\x81\x81\0\0\0\0a", 1002), // a masked frame from a server
        (b"\x81\x01\xff", 1007),      // text that is not UTF-8
    ] {
        let (transport, mut peer) = connected(|_| {}).await;
        peer.get_mut().write_all(frame).await.unwrap();
        let error = closed(transport.receive(1, SOON).await.unwrap_err());
        assert_eq!(error.close.code, Some(code), "{frame:?}: {error}");
        assert_eq!(error.close.initiator, CloseInitiator::Local);
    }
}

#[tokio::test]
async fn origin_and_headers_are_sent() {
    let (listener, port) = listen().await;
    let mut options = at(port);
    options.ws.origin = Some("https://app.example.org".to_owned());
    options.ws.headers = vec![("X-Test".to_owned(), "v".to_owned())];
    let transport = WebSocketTransport::new();
    let mut seen = Vec::new();
    // Reason: the signature is the library's.
    #[allow(clippy::result_large_err, clippy::unnecessary_wraps)]
    let inspect = |request: &Request, response: Response| {
        for name in ["origin", "x-test"] {
            seen.push(request.headers()[name].to_str().unwrap().to_owned());
        }
        seen.push(request.uri().to_string());
        Ok(response)
    };
    let (connect, _peer) = tokio::join!(transport.connect("", 0, &options), async {
        let (stream, _) = listener.accept().await.unwrap();
        tokio_tungstenite::accept_hdr_async(stream, inspect)
            .await
            .unwrap()
    });
    connect.unwrap();
    assert_eq!(seen, ["https://app.example.org", "v", "/ws?token=hunter2"]);
}

/// A redirect would carry the caller's headers to a host it did not name.
#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (listener, port) = listen().await;
    let options = at(port);
    let transport = WebSocketTransport::new();
    let (connect, ()) = tokio::join!(transport.connect("", 0, &options), async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 4096]).await.unwrap();
        let answer = format!("HTTP/1.1 302 Found\r\nLocation: ws://127.0.0.1:{port}/\r\n\r\n");
        stream.write_all(answer.as_bytes()).await.unwrap();
    });
    assert!(matches!(connect, Err(TransportError::Connect { .. })));
}

#[tokio::test]
async fn a_server_that_never_answers_times_out() {
    let (_listener, port) = listen().await;
    let options = ConnectOptions {
        timeout: Duration::from_millis(100),
        ..at(port)
    };
    let transport = WebSocketTransport::new();
    let error = transport.connect("", 0, &options).await.unwrap_err();
    assert!(matches!(error, TransportError::ConnectTimeout { .. }));
}

#[tokio::test]
async fn a_peer_that_does_not_read_cannot_block_forever() {
    let (transport, _peer) = connected(|o| o.write_timeout = Duration::from_millis(200)).await;
    let data = vec![b'x'; 1 << 20];
    let error = soon(async {
        loop {
            // Fills the socket buffers, then stalls.
            if let Err(error) = transport.send(&data).await {
                return closed(error);
            }
        }
    })
    .await;
    assert_eq!(error.close.summary(), "local close write timeout");
    assert!(!transport.is_connected());
    // The peer says nothing, and does not end it either.
    let end = closed(transport.receive(1, SOON).await.unwrap_err());
    assert_eq!(end.close, error.close);
}

#[tokio::test]
async fn dropping_the_transport_closes_the_socket() {
    let (transport, mut peer) = connected(|_| {}).await;
    drop(transport);
    while let Some(Ok(_)) = soon(peer.next()).await {}
}

/// Certificates are verified, and a private CA can be trusted explicitly.
#[tokio::test]
async fn tls_verifies_the_server() {
    let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key.into())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let (listener, port) = listen().await;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            // The client that does not trust the certificate hangs up.
            if let Ok(stream) = acceptor.accept(stream).await {
                let mut peer = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(message)) = peer.next().await {
                    if message.is_text() {
                        peer.send(message).await.unwrap();
                    }
                }
            }
        }
    });
    let transport = WebSocketTransport::new();
    let mut options = ConnectOptions::default();
    let error = transport
        .connect("127.0.0.1", port, &options)
        .await
        .unwrap_err();
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert!(cause.contains("certificate"), "{cause}");
    // Nor will it be trusted the next time.
    assert!(ConnectorError::from(error).is_permanent());

    options.ws.extra_roots_pem = made.cert.pem().into_bytes();
    transport
        .connect("127.0.0.1", port, &options)
        .await
        .unwrap();
    transport.send(b"secure").await.unwrap();
    assert_eq!(transport.receive(1, SOON).await.unwrap(), b"secure");
    transport.disconnect().await.unwrap();

    // A bundle that holds no usable certificate is an error, not "no CA".
    let broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    for pem in [broken, "not PEM"] {
        options.ws.extra_roots_pem = pem.as_bytes().to_vec();
        let connect = transport.connect("127.0.0.1", port, &options);
        let error = connect.await.unwrap_err();
        assert!(
            matches!(error, TransportError::InvalidParameter { .. }),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn bad_arguments_are_refused_before_any_traffic() {
    let (transport, mut peer) = connected(|_| {}).await;
    assert!(matches!(
        transport.receive(0, SOON).await,
        Err(TransportError::InvalidParameter { .. })
    ));
    let error = transport.send(&vec![0; (64 << 20) + 1]).await.unwrap_err();
    assert!(error.to_string().contains("longer than"), "{error}");
    // Neither cost the connection.
    transport.send(b"fine").await.unwrap();
    assert_eq!(
        soon(peer.next()).await.unwrap().unwrap(),
        Message::text("fine")
    );
}

/// Two connects at once leave one connection, and the other is closed.
#[tokio::test]
async fn racing_connects_leave_one_connection() {
    let (listener, port) = listen().await;
    let options = at(port);
    let transport = WebSocketTransport::new();
    let (first, second, mut peers) = tokio::join!(
        transport.connect("", 0, &options),
        transport.connect("", 0, &options),
        async {
            let mut peers = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                peers.push(tokio_tungstenite::accept_async(stream).await.unwrap());
            }
            peers
        }
    );
    first.unwrap();
    second.unwrap();
    transport.send(b"to the last").await.unwrap();
    let mut heard = Vec::new();
    for peer in &mut peers {
        heard.push(match soon(peer.next()).await {
            Some(Ok(message)) => message.is_text(),
            _ => false,
        });
    }
    heard.sort_unstable();
    assert_eq!(heard, [false, true]);
    assert!(transport.is_connected());
}

/// A ping is answered and is not data.
#[tokio::test]
async fn a_ping_is_not_received() {
    let (transport, mut peer) = connected(|_| {}).await;
    peer.send(Message::Ping(b"p".to_vec().into()))
        .await
        .unwrap();
    peer.send(Message::text("data")).await.unwrap();
    assert_eq!(transport.receive(1, SOON).await.unwrap(), b"data");
    let pong = soon(peer.next()).await.unwrap().unwrap();
    assert_eq!(pong, Message::Pong(b"p".to_vec().into()));
}

/// Neither the message nor what caused it repeats what is secret in a URL. One
/// with user info is refused before there is any traffic.
#[tokio::test]
async fn a_failed_connect_does_not_say_the_credentials() {
    let (listener, port) = listen().await;
    drop(listener);
    let mut urls = vec![format!("ws://127.0.0.1:{port}/ws?t=hunter2#hunter2")];
    let doc = corpus();
    let rows = cases(&doc, "shown_urls", 15).iter();
    let rows = rows.map(|row| row["url"].as_str().unwrap());
    urls.extend(rows.filter(|url| url.contains('@')).map(str::to_owned));
    assert_eq!(urls.len(), 13);
    for url in urls {
        let mut options = at(port);
        options.ws.url = Some(url);
        let transport = WebSocketTransport::new();
        let error = transport.connect("", 0, &options).await.unwrap_err();
        let mut cause: Option<&dyn std::error::Error> = Some(&error);
        while let Some(error) = cause {
            let said = format!("{error} {error:?}");
            assert!(!said.contains("hunter"), "{said}");
            cause = error.source();
        }
    }
}
