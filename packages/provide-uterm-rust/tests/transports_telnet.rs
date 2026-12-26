// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The telnet transport: the `CPython` corpora, the Go conformance vectors,
//! and the Go port's live tests against an in-test server.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use provide_uterm::transports::*;
use serde_json::Value;
use tokio::io::{
    duplex, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf,
};
use tokio::net::{TcpListener, TcpStream};

const SOON: Duration = Duration::from_secs(5);
const OFFER: [u8; 6] = [255, 251, 0, 255, 251, 3];

fn corpus(path: &str) -> Value {
    let path = format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).expect(&path)).expect(&path)
}

fn bytes(value: &Value) -> Vec<u8> {
    let items = value.as_array().unwrap().iter();
    items
        .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
        .collect()
}

fn cases<'a>(doc: &'a Value, section: &str, want: usize) -> &'a [Value] {
    let cases = doc[section].as_array().unwrap();
    assert_eq!(cases.len(), want, "{section}");
    cases
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

/// A transport connected to an in-memory peer that has read the offer.
async fn attached(options: &ConnectOptions) -> (TelnetTransport, DuplexStream) {
    let (near, mut far) = duplex(1 << 20);
    let transport = TelnetTransport::new();
    transport.attach(near, None, options).await.unwrap();
    assert_eq!(read_exactly(&mut far, 6).await, OFFER);
    (transport, far)
}

async fn read_exactly(peer: &mut (impl AsyncRead + Unpin), n: usize) -> Vec<u8> {
    let mut data = vec![0; n];
    peer.read_exact(&mut data).await.unwrap();
    data
}

/// Everything the transport wrote, found by closing it.
async fn wire(transport: &TelnetTransport, peer: &mut DuplexStream) -> Vec<u8> {
    transport.disconnect().await.unwrap();
    let mut data = Vec::new();
    peer.read_to_end(&mut data).await.unwrap();
    data
}

fn closed(error: TransportError) -> TransportClosedError {
    match error {
        TransportError::Closed(closed) => closed,
        other => panic!("want a close, got {other:?}"),
    }
}

fn event(value: &TelnetEvent) -> (bool, u8, u8, Vec<u8>) {
    match value {
        TelnetEvent::Negotiate { command, option } => (false, command.as_byte(), *option, vec![]),
        TelnetEvent::Subnegotiation(body) => match body.split_first() {
            Some((option, body)) => (true, TELNET_SB, *option, body.to_vec()),
            None => (true, TELNET_SB, 0, vec![]),
        },
    }
}

#[test]
fn the_parser_replays_telnetparse_golden() {
    let doc = corpus("provide-uterm-ts/testdata/telnetparse_golden.json");
    let want_events = |value: &Value| -> Vec<_> {
        let byte = |v: &Value| u8::try_from(v.as_u64().unwrap()).unwrap();
        let events = value.as_array().unwrap().iter();
        events
            .map(|e| {
                let is_sub = e["is_sub"].as_bool().unwrap();
                (is_sub, byte(&e["cmd"]), byte(&e["opt"]), bytes(&e["body"]))
            })
            .collect()
    };
    for case in cases(&doc, "escapes", 6) {
        assert_eq!(escape_iac(&bytes(&case["input"])), bytes(&case["output"]));
    }
    for case in cases(&doc, "parses", 22) {
        let last = case["final"].as_bool().unwrap();
        let got = parse_telnet_buffer(&bytes(&case["input"]), last);
        let name = &case["name"];
        assert_eq!(got.payload, bytes(&case["payload"]), "{name}");
        assert_eq!(got.consumed as u64, case["consumed"], "{name}");
        let events: Vec<_> = got.events.iter().map(event).collect();
        assert_eq!(events, want_events(&case["events"]), "{name}");
    }
    let stream = bytes(&doc["stream"]);
    let pieces = doc["stream_in_pieces"].as_object().unwrap();
    assert_eq!(pieces.len(), 3);
    for (size, want) in pieces {
        let (mut buf, mut payload, mut events) = (Vec::new(), Vec::new(), Vec::new());
        for piece in stream.chunks(size.parse().unwrap()) {
            buf.extend_from_slice(piece);
            let parsed = parse_telnet_buffer(&buf, false);
            buf.drain(..parsed.consumed);
            payload.extend(parsed.payload);
            events.extend(parsed.events.iter().map(event));
        }
        assert_eq!(payload, bytes(&want["payload"]), "in {size}s");
        assert_eq!(events, want_events(&want["events"]), "in {size}s");
        assert_eq!(buf, bytes(&want["leftover"]), "in {size}s");
    }
}

#[tokio::test]
async fn the_parser_replays_telnet_golden() {
    let doc = corpus("provide-uterm-ts/testdata/telnet_golden.json");
    for (name, got) in [
        ("IAC", TELNET_IAC),
        ("WILL", TELNET_WILL),
        ("WONT", TELNET_WONT),
        ("DO", TELNET_DO),
        ("DONT", TELNET_DONT),
        ("SB", TELNET_SB),
        ("SE", TELNET_SE),
        ("OPT_BINARY", TELNET_BINARY),
        ("OPT_ECHO", TELNET_ECHO),
        ("OPT_SGA", TELNET_SGA),
        ("OPT_NAWS", TELNET_NAWS),
        ("OPT_TTYPE", TELNET_TTYPE),
    ] {
        assert_eq!(doc["constants"][name], got, "{name}");
    }
    for case in cases(&doc, "parses", 20) {
        for (mode, last) in [("streaming", false), ("final", true)] {
            let (name, want) = (&case["name"], &case[mode]);
            let got = parse_telnet_buffer(&bytes(&case["bytes"]), last);
            assert_eq!(got.payload, bytes(&want["payload"]), "{name} {mode}");
            assert_eq!(got.consumed as u64, want["consumed"], "{name} {mode}");
            let events: Vec<Value> = got
                .events
                .iter()
                .map(|e| match e {
                    TelnetEvent::Negotiate { command, option } => {
                        serde_json::json!(["negotiate", command.as_byte(), option])
                    }
                    TelnetEvent::Subnegotiation(body) => {
                        serde_json::json!(["subnegotiation", 0, body])
                    }
                })
                .collect();
            assert_eq!(Value::from(events), want["events"], "{name} {mode}");
        }
    }
    for case in cases(&doc, "sends", 6) {
        assert_eq!(escape_iac(&bytes(&case["bytes"])), bytes(&case["escaped"]));
    }
    // The options agreed to are exactly the listed ones.
    let (dos, wills) = (bytes(&doc["do_accepts"]), bytes(&doc["will_accepts"]));
    for option in 0..=255 {
        let mut negotiator = TelnetNegotiator::new(80, 25, "ANSI");
        let mut reply = Vec::new();
        for (command, accepts, refusal) in [
            (TelnetCommand::Do, &dos, TELNET_WONT),
            (TelnetCommand::Will, &wills, TELNET_DONT),
        ] {
            reply.clear();
            negotiator.answer(&TelnetEvent::Negotiate { command, option }, &mut reply);
            let refused = reply == [TELNET_IAC, refusal, option];
            assert_eq!(refused, !accepts.contains(&option), "{command:?} {option}");
        }
    }
}

#[tokio::test]
async fn the_transport_replays_telnet_transport_golden() {
    let doc = corpus("provide-uterm-ts/testdata/telnet_transport_golden.json");
    let options = ConnectOptions::default();
    assert_eq!(doc["cols"], options.cols);
    assert_eq!(doc["rows"], options.rows);
    assert_eq!(doc["term"], options.term.as_str());
    assert_eq!(
        doc["default_connect_timeout_s"],
        options.timeout.as_secs_f64()
    );
    assert_eq!(doc["max_rx_buffer"], MAX_RX_BUF_BYTES as u64);
    assert_eq!(bytes(&doc["handshake"]["opening_offer"]), OFFER);

    for case in cases(&doc, "answers", 15) {
        let (transport, mut peer) = attached(&options).await;
        peer.write_all(&bytes(&case["incoming"])).await.unwrap();
        let payload = transport.receive(4096, SOON).await.unwrap();
        assert_eq!(payload, bytes(&case["payload"]), "{}", case["name"]);
        let reply = wire(&transport, &mut peer).await;
        assert_eq!(reply, bytes(&case["reply"]), "{}", case["name"]);
    }
    for case in cases(&doc, "sends", 7) {
        let (transport, mut peer) = attached(&options).await;
        transport.send(&bytes(&case["input"])).await.unwrap();
        let sent = wire(&transport, &mut peer).await;
        assert_eq!(sent, bytes(&case["wire"]), "{}", case["name"]);
    }
    for case in cases(&doc, "receives", 5) {
        let (transport, mut peer) = attached(&options).await;
        let chunks = case["chunks"].as_array().unwrap();
        for (chunk, payload) in chunks.iter().zip(case["payloads"].as_array().unwrap()) {
            peer.write_all(&bytes(chunk)).await.unwrap();
            let got = transport.receive(4096, SOON).await.unwrap();
            assert_eq!(got, bytes(payload), "{}", case["name"]);
        }
    }

    let (transport, mut peer) = attached(&options).await;
    transport.set_size(132, 43).await.unwrap();
    assert_eq!(
        wire(&transport, &mut peer).await,
        bytes(&doc["set_size"]["wire"])
    );
}

#[tokio::test]
async fn negotiation_sequences_match_the_reference() {
    let doc = corpus("provide-uterm-ts/testdata/telnet_transport_golden.json");
    let sequences = &doc["sequences"];
    let naws = [TELNET_IAC, TELNET_DO, TELNET_NAWS];

    let (transport, mut peer) = attached(&ConnectOptions::default()).await;
    transport.set_size(132, 43).await.unwrap();
    let resize = bytes(&doc["set_size"]["wire"]);
    assert_eq!(read_exactly(&mut peer, resize.len()).await, resize);
    peer.write_all(&naws).await.unwrap();
    transport.receive(4096, SOON).await.unwrap();
    let want = bytes(&sequences["naws_after_resize"]);
    assert_eq!(wire(&transport, &mut peer).await, want);

    let mut negotiator = TelnetNegotiator::new(255, 25, "ANSI");
    let mut out = Vec::new();
    negotiator.resize(255, 25, &mut out);
    assert_eq!(out, bytes(&sequences["naws_with_a_command_byte"]));

    // A peer's WILL marks the option settled, so no WILL of ours follows.
    let mut negotiator = TelnetNegotiator::new(80, 25, "ANSI");
    let mut out = Vec::new();
    for command in [TelnetCommand::Will, TelnetCommand::Do] {
        out.clear();
        let option = TELNET_NAWS;
        negotiator.answer(&TelnetEvent::Negotiate { command, option }, &mut out);
    }
    let want = bytes(&sequences["incoming_will_suppresses_our_will"]);
    assert_eq!(out, want);
}

#[tokio::test]
async fn failures_read_as_in_the_reference() {
    let doc = corpus("provide-uterm-ts/testdata/telnet_transport_golden.json");
    let failures = &doc["failures"];
    let transport = TelnetTransport::new();
    let error = transport.send(b"x").await.unwrap_err();
    assert_eq!(error.to_string(), text(&failures["send_before_connect"]));
    let error = transport.receive(1, SOON).await.unwrap_err();
    assert_eq!(error.to_string(), text(&failures["receive_before_connect"]));
    let error = transport.set_size(1, 1).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        text(&failures["set_size_before_connect"])
    );

    let (transport, peer) = attached(&ConnectOptions::default()).await;
    drop(peer);
    let error = transport.receive(4096, SOON).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        text(&failures["closed_with_nothing_buffered"])
    );
    assert!(!transport.is_connected());

    let (transport, mut peer) = attached(&ConnectOptions::default()).await;
    peer.write_all(b"a\xff").await.unwrap();
    drop(peer);
    let partial = &failures["partial_then_close"];
    let first = transport.receive(4096, SOON).await.unwrap();
    assert_eq!(first, bytes(&partial["first"]));
    let second = transport.receive(4096, SOON).await.unwrap();
    assert_eq!(second, bytes(&partial["second"]));
    transport.receive(4096, SOON).await.unwrap_err();

    let (transport, mut peer) = attached(&ConnectOptions::default()).await;
    let error = overflow(&transport, &mut peer).await;
    assert_eq!(
        error.to_string(),
        text(&failures["unbounded_subnegotiation"])
    );
    assert!(!transport.is_connected());
}

/// Sends an endless subnegotiation until the transport refuses it.
async fn overflow(transport: &TelnetTransport, peer: &mut DuplexStream) -> TransportError {
    peer.write_all(&[TELNET_IAC, TELNET_SB, TELNET_TTYPE])
        .await
        .unwrap();
    peer.write_all(&vec![0; MAX_RX_BUF_BYTES + 1])
        .await
        .unwrap();
    loop {
        match transport.receive(65536, SOON).await {
            Ok(data) => assert_eq!(data, b"", "nothing to deliver"),
            Err(error) => return error,
        }
    }
}

/// A stream whose reads and writes fail as told.
#[derive(Default)]
struct Broken {
    /// What came in before that.
    said: Vec<u8>,
    read: Option<io::ErrorKind>,
    write: Option<io::ErrorKind>,
}

impl AsyncRead for Broken {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        into: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.said.is_empty() {
            into.put_slice(&std::mem::take(&mut self.get_mut().said));
            return Poll::Ready(Ok(()));
        }
        self.read
            .map_or(Poll::Pending, |kind| Poll::Ready(Err(kind.into())))
    }
}

impl AsyncWrite for Broken {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(match self.write {
            Some(kind) => Err(kind.into()),
            None => Ok(data.len()),
        })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn closes_are_attributed_as_in_the_vectors() {
    let doc = corpus("provide-uterm-go/transports/testdata/behavior_vectors.json");
    for case in cases(&doc["close_cases"], "telnet", 6) {
        let operation = text(&case["operation"]);
        let error = if let "eof" | "rx_buffer_cap" = text(&case["event"]) {
            let (transport, mut peer) = attached(&ConnectOptions::default()).await;
            if case["event"] == "eof" {
                drop(peer);
                transport.receive(4096, SOON).await.unwrap_err()
            } else {
                overflow(&transport, &mut peer).await
            }
        } else {
            let kind = match text(&case["event"]) {
                "reset" => io::ErrorKind::ConnectionReset,
                "broken_pipe" => io::ErrorKind::BrokenPipe,
                other => panic!("unknown event {other}"),
            };
            let stream = Broken {
                read: (operation == "receive").then_some(kind),
                write: (operation == "send").then_some(kind),
                ..Broken::default()
            };
            let transport = TelnetTransport::new();
            let options = ConnectOptions::default();
            transport.attach(stream, None, &options).await.unwrap();
            let error = if operation == "send" {
                transport.send(b"x").await.unwrap_err()
            } else {
                transport.receive(4096, SOON).await.unwrap_err()
            };
            assert!(!transport.is_connected(), "{}", case["name"]);
            error
        };
        let close = closed(error).close;
        assert_eq!(
            close.initiator.as_str(),
            case["initiator"],
            "{}",
            case["name"]
        );
        assert_eq!(
            serde_json::json!(close.code),
            case["code"],
            "{}",
            case["name"]
        );
        assert_eq!(close.reason, text(&case["reason"]), "{}", case["name"]);
    }
}

async fn broken(said: &[u8], read: Option<io::ErrorKind>) -> TelnetTransport {
    let stream = Broken {
        said: said.to_vec(),
        read,
        write: Some(io::ErrorKind::BrokenPipe),
    };
    let transport = TelnetTransport::new();
    let options = ConnectOptions::default();
    transport.attach(stream, None, &options).await.unwrap();
    transport
}

/// A question among it is not answered any more, and takes nothing along.
#[tokio::test]
async fn what_the_peer_said_last_outlives_a_failed_send() {
    let transport = broken(
        b"last \xff\xfd\x18words",
        Some(io::ErrorKind::ConnectionReset),
    )
    .await;
    let error = closed(transport.send(b"x").await.unwrap_err());
    assert_eq!(error.message, "Send failed");
    assert!(!transport.is_connected());
    let again = transport.send(b"x").await.unwrap_err();
    assert!(matches!(again, TransportError::NotConnected), "{again}");
    let resized = transport.set_size(1, 1).await.unwrap_err();
    assert!(matches!(resized, TransportError::NotConnected), "{resized}");
    assert_eq!(transport.receive(4096, SOON).await.unwrap(), b"last words");
    let end = closed(transport.receive(4096, SOON).await.unwrap_err());
    assert_eq!(end.close.initiator, CloseInitiator::Remote);
    let over = transport.receive(4096, SOON).await.unwrap_err();
    assert!(matches!(over, TransportError::NotConnected), "{over}");
}

#[tokio::test(start_paused = true)]
async fn an_end_that_does_not_come_after_a_failed_send_is_given_up() {
    let transport = broken(b"", None).await;
    let hour = Duration::from_secs(3600);
    let started = tokio::time::Instant::now();
    let failing = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        transport.send(b"x").await.unwrap_err()
    };
    let (received, failed) = tokio::join!(transport.receive(4096, hour), failing);
    assert_eq!(started.elapsed().as_secs(), 3);
    assert_eq!(closed(received.unwrap_err()).close, closed(failed).close);
}

/// Nor is one waited for that never stops talking.
#[tokio::test(start_paused = true)]
async fn a_peer_that_goes_on_talking_after_a_failed_send_is_left() {
    let (near, mut far) = duplex(64);
    let transport = TelnetTransport::new();
    let options = ConnectOptions::default();
    transport.attach(near, None, &options).await.unwrap();
    closed(transport.send(&[b'x'; 1000]).await.unwrap_err());
    let talking = async {
        while far.write_all(b"still here").await.is_ok() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let listening = async {
        let mut heard = 0;
        while let Ok(data) = transport.receive(4096, SOON).await {
            heard += data.len();
        }
        heard
    };
    let listening = tokio::time::timeout(SOON, listening);
    let heard = tokio::select! {
        heard = listening => heard.unwrap(),
        () = talking => 0,
    };
    assert!(heard >= 100, "{heard}");
}

// Go's live tests, over loopback.

async fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

async fn connected() -> (TelnetTransport, TcpStream) {
    let (listener, port) = listen().await;
    let transport = TelnetTransport::new();
    let options = ConnectOptions::default();
    let (connect, accept) = tokio::join!(
        transport.connect("127.0.0.1", port, &options),
        listener.accept()
    );
    connect.unwrap();
    let mut peer = accept.unwrap().0;
    assert_eq!(read_exactly(&mut peer, 6).await, OFFER);
    (transport, peer)
}

#[tokio::test]
async fn a_live_session_negotiates_and_carries_data() {
    let (transport, mut peer) = connected().await;
    assert!(transport.is_connected());
    assert_eq!(transport.peer_ip(), "127.0.0.1".parse::<IpAddr>().ok());

    let incoming = [&[255, 253, 24, 255, 250, 24, 1, 255, 240][..], b"login: "].concat();
    peer.write_all(&incoming).await.unwrap();
    let mut got = Vec::new();
    while got != b"login: " {
        got.extend(transport.receive(4096, SOON).await.unwrap());
    }
    let ttype = [255, 250, 24, 0, b'A', b'N', b'S', b'I', 255, 240];
    let want = [&[255, 251, 24][..], &ttype, &ttype].concat();
    assert_eq!(read_exactly(&mut peer, want.len()).await, want);

    transport.send(b"\x7f\xffok").await.unwrap();
    assert_eq!(read_exactly(&mut peer, 5).await, b"\x08\xff\xffok");

    drop(peer);
    let error = transport.receive(4096, SOON).await.unwrap_err();
    assert_eq!(closed(error).close.initiator, CloseInitiator::Remote);
    assert_eq!(transport.peer_ip(), None);
}

#[tokio::test]
async fn a_refused_connection_leaves_the_transport_disconnected() {
    let (listener, port) = listen().await;
    drop(listener);
    let transport = TelnetTransport::new();
    let options = ConnectOptions::default();
    let error = transport
        .connect("127.0.0.1", port, &options)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("Failed to connect to 127.0.0.1:{port}")
    );
    assert!(!transport.is_connected());
}

#[tokio::test]
async fn bad_parameters_are_refused_before_dialing() {
    let transport = TelnetTransport::new();
    let options = ConnectOptions::default();
    let flat = ConnectOptions {
        rows: 0,
        ..ConnectOptions::default()
    };
    for (host, port, options) in [("", 1, &options), ("h", 0, &options), ("h", 1, &flat)] {
        let error = transport.connect(host, port, options).await.unwrap_err();
        assert!(
            matches!(error, TransportError::InvalidParameter { .. }),
            "{error}"
        );
    }
    let (transport, _peer) = attached(&options).await;
    for error in [
        transport.receive(0, SOON).await.unwrap_err(),
        transport.set_size(0, 1).await.unwrap_err(),
    ] {
        assert!(
            matches!(error, TransportError::InvalidParameter { .. }),
            "{error}"
        );
    }
    assert!(transport.is_connected(), "a caller's mistake is not a drop");
}

#[tokio::test]
async fn connecting_again_replaces_the_connection() {
    let (transport, mut first) = connected().await;
    let (listener, port) = listen().await;
    let options = ConnectOptions::default();
    let (connect, accept) = tokio::join!(
        transport.connect("127.0.0.1", port, &options),
        listener.accept()
    );
    connect.unwrap();
    let mut second = accept.unwrap().0;
    assert_eq!(
        first.read(&mut [0; 16]).await.unwrap(),
        0,
        "the old one ends"
    );
    second.write_all(b"new").await.unwrap();
    assert_eq!(transport.receive(4096, SOON).await.unwrap(), b"new");
}

#[tokio::test(start_paused = true)]
async fn a_quiet_line_times_out_without_a_close() {
    let (transport, mut peer) = attached(&ConnectOptions::default()).await;
    assert_eq!(transport.receive(4096, SOON).await.unwrap(), b"");
    assert!(transport.is_connected());
    peer.write_all(b"late").await.unwrap();
    // A zero timeout still picks up what is there.
    let got = transport.receive(4096, Duration::ZERO).await.unwrap();
    assert_eq!(got, b"late");
}

#[tokio::test]
async fn max_bytes_bounds_one_read() {
    let (transport, mut peer) = attached(&ConnectOptions::default()).await;
    peer.write_all(b"abcde").await.unwrap();
    for want in [&b"ab"[..], b"cd", b"e"] {
        assert_eq!(transport.receive(2, SOON).await.unwrap(), want);
    }
}

#[tokio::test]
async fn disconnect_wakes_a_waiting_receive() {
    let (transport, _peer) = attached(&ConnectOptions::default()).await;
    let receive = transport.receive(4096, Duration::MAX);
    let (received, disconnected) = tokio::join!(receive, transport.disconnect());
    disconnected.unwrap();
    let error = closed(received.unwrap_err());
    assert_eq!(error.close, TransportClose::new(CloseInitiator::Local));
    transport.disconnect().await.unwrap();
}

/// Go's port holds a lock across an unbounded write here and hangs.
#[tokio::test(start_paused = true)]
async fn a_peer_that_does_not_read_cannot_block_forever() {
    let (near, mut far) = duplex(64);
    let transport = TelnetTransport::new();
    let options = ConnectOptions::default();
    transport.attach(near, None, &options).await.unwrap();
    let send = transport.send(&[b'x'; 1000]);
    let error = closed(send.await.unwrap_err());
    assert_eq!(error.close.summary(), "local close write timeout");
    assert!(!transport.is_connected());
    assert_eq!(read_exactly(&mut far, 6).await, OFFER);
}

#[tokio::test(start_paused = true)]
async fn unread_answers_do_not_accumulate_without_bound() {
    let (near, mut far) = duplex(64 * 1024);
    let transport = TelnetTransport::new();
    let options = ConnectOptions {
        term: "x".repeat(128),
        ..ConnectOptions::default()
    };
    transport.attach(near, None, &options).await.unwrap();
    let asks = [255, 253, 24].repeat(20_000);
    let mut error = None;
    for _ in 0..4 {
        far.write_all(&asks).await.unwrap();
        if let Err(e) = transport.receive(65536, SOON).await {
            error = Some(e);
            break;
        }
    }
    let close = closed(error.expect("the backlog is bounded")).close;
    assert_eq!(close.summary(), "local close send backlog exceeded");
}

/// Dropping the future is this port's context cancellation: nothing already
/// taken off the wire may be lost, nor a half-written frame torn.
#[tokio::test(start_paused = true)]
async fn cancelled_calls_lose_nothing() {
    let (near, mut far) = duplex(64);
    let transport = TelnetTransport::new();
    let options = ConnectOptions::default();
    transport.attach(near, None, &options).await.unwrap();
    let long = [b'x'; 100];
    let cancelled = tokio::time::timeout(SOON, transport.send(&long)).await;
    cancelled.unwrap_err();
    assert!(transport.is_connected());

    // The queue is full, so the answer cannot be flushed: the receive below
    // is cancelled between parsing the payload and returning it.
    far.write_all(b"\xff\xfd\x1fdata").await.unwrap();
    let receive = transport.receive(4096, Duration::from_secs(3600));
    tokio::time::timeout(SOON, receive).await.unwrap_err();
    assert_eq!(transport.receive(4096, SOON).await.unwrap(), b"data");

    let naws = [255, 251, 31, 255, 250, 31, 0, 80, 0, 25, 255, 240];
    let want = [&OFFER[..], &long, &naws, b"end"].concat();
    let (sent, got) = tokio::join!(transport.send(b"end"), read_exactly(&mut far, want.len()));
    sent.unwrap();
    assert_eq!(got, want);
}
