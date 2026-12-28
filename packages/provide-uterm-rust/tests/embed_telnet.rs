// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Telnet and transport upstreams of embedded sessions: the `CPython` corpus,
//! the unit tests of the Go and Python ports, and properties of the wire.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::embed::*;
use provide_uterm::transports::{
    escape_iac, parse_telnet_buffer, CloseInitiator, ConnectOptions, ConnectionTransport,
    TelnetTransport, TransportClose, TransportClosedError, TransportError, TransportFuture,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SOON: Duration = Duration::from_secs(10);

async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, future).await.expect("in time")
}

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../provide-uterm-ts/testdata/embedtypes_golden.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn bytes(value: &Value) -> Vec<u8> {
    let numbers = value.as_array().unwrap().iter();
    numbers.map(byte).collect()
}

fn byte(value: &Value) -> u8 {
    u8::try_from(value.as_u64().unwrap()).unwrap()
}

/// `null` and an empty list both ask for nothing.
fn strings(value: &Value) -> Vec<String> {
    let strings = value.as_array().into_iter().flatten();
    strings.map(|s| s.as_str().unwrap().to_owned()).collect()
}

fn cases<'a>(golden: &'a Value, name: &str, count: usize) -> &'a [Value] {
    let cases = golden[name].as_array().unwrap();
    assert_eq!(cases.len(), count, "{name}");
    cases
}

fn wide() -> DefaultTelnetPolicy {
    DefaultTelnetPolicy {
        terminal_type: "xterm-256color".into(),
        window_size: (1000, 300),
    }
}

#[test]
fn golden_defaults() {
    let golden = golden();
    let policy = DefaultTelnetPolicy::default();
    assert_eq!(golden["default_terminal_type"], policy.terminal_type());
    let (cols, rows) = policy.window_size();
    assert_eq!(
        golden["default_window_size"],
        serde_json::json!([cols, rows])
    );
    let client = ClientMetadata::new("c");
    assert_eq!(golden["default_queue_capacity"], client.queue_capacity);
    assert_eq!(golden["default_backpressure"], "DROP_OLDEST");
    assert_eq!(client.backpressure, BackpressurePolicy::DropOldest);
    let actions = [
        ("pass", InterceptResult::Pass),
        ("replace", InterceptResult::Replace(b"xy".to_vec())),
        ("consume", InterceptResult::Consume),
        ("defer", InterceptResult::Defer),
        ("inject", InterceptResult::Inject(b"z".to_vec())),
    ];
    assert_eq!(cases(&golden, "intercept_actions", 5)[0], "PASS");
    for (name, result) in actions {
        let payload = match result {
            InterceptResult::Replace(data) | InterceptResult::Inject(data) => Some(data),
            _ => None,
        };
        let want = &golden["intercept_defaults"][name];
        assert_eq!(want[0], name.to_uppercase());
        assert_eq!(want[1], serde_json::json!(payload), "{name}");
    }
}

#[test]
fn golden_filters() {
    let golden = golden();
    for case in cases(&golden, "filters", 13) {
        let filter = ClientFilter {
            require_any_tag: strings(&case["require_any_tag"]),
            exclude_tags: strings(&case["exclude_tags"]),
            predicate: None,
        };
        let client = ClientMetadata {
            tags: strings(&case["tags"]).into_iter().collect(),
            ..ClientMetadata::new("c")
        };
        assert_eq!(case["result"], filter.matches(&client), "{}", case["name"]);
        for answer in [false, true] {
            let filter = ClientFilter {
                predicate: Some(Arc::new(move |client| client.client_id == "c" && answer)),
                ..filter.clone()
            };
            assert_eq!(case["result"] == true && answer, filter.matches(&client));
        }
    }
}

#[test]
fn golden_negotiation() {
    let golden = golden();
    let policy = DefaultTelnetPolicy::default();
    for case in cases(&golden, "options", 7) {
        let reply = policy.on_option(byte(&case["command"]), byte(&case["option"]));
        assert_eq!(reply, bytes(&case["reply"]), "{}", case["name"]);
    }
    for case in cases(&golden, "subnegotiations", 7) {
        let (option, body) = (byte(&case["option"]), bytes(&case["body"]));
        for (policy, reply) in [(&policy, "reply"), (&wide(), "wide_reply")] {
            let got = policy.on_subnegotiation(option, &body);
            assert_eq!(got, bytes(&case[reply]), "{}", case["name"]);
        }
    }
    assert_eq!(
        wide().on_subnegotiation(31, &[]),
        bytes(&golden["wide_window"])
    );
    let foreign = DefaultTelnetPolicy {
        terminal_type: "xterm-\u{e9}".into(),
        ..DefaultTelnetPolicy::default()
    };
    assert_eq!(
        foreign.on_subnegotiation(24, &[1]),
        bytes(&golden["unencodable_terminal_type"])
    );
}

type Events = Arc<Mutex<Vec<(WireEventKind, Vec<u8>, String)>>>;

fn hooked(upstream: &ScriptedTelnetUpstream) -> Events {
    let events = Events::default();
    let seen = Arc::clone(&events);
    upstream.set_wire_hook(move |kind, data, detail| {
        let event = (kind, data.to_vec(), detail.to_owned());
        seen.lock().unwrap().push(event);
    });
    events
}

#[tokio::test]
async fn scripted_telnet_serves_a_session() {
    let policy = DefaultTelnetPolicy {
        terminal_type: "ANSI-BBS".into(),
        ..DefaultTelnetPolicy::default()
    };
    let upstream = Arc::new(ScriptedTelnetUpstream::new(Arc::new(policy)));
    let events = hooked(&upstream);
    upstream.push_wire(&[255, 253, 0]).unwrap();
    upstream.push_wire(&[255, 250, 24, 1]).unwrap();
    upstream.push_wire(&[255, 240]).unwrap();
    let session = Hub::new()
        .create_session(SessionOptions::default())
        .unwrap();
    let client = session
        .attach_client(ClientMetadata::new("c1"))
        .await
        .unwrap();
    session.connect_upstream(upstream.clone()).await.unwrap();
    upstream.push_wire(b"GO\xff\xff").unwrap();
    assert_eq!(soon(client.receive()).await.unwrap(), b"GO\xff");
    session.send_to_upstream(&[255, 1]).await.unwrap();
    assert_eq!(
        upstream.sent_wire(),
        [
            &[255, 251, 0][..],
            b"\xff\xfa\x18\x00ANSI-BBS\xff\xf0",
            &[255, 255, 1],
        ]
    );
    let want = [
        (WireEventKind::Iac, vec![255, 253, 0], "neg".to_owned()),
        (WireEventKind::Negotiation, vec![1], "sb".to_owned()),
    ];
    assert_eq!(*events.lock().unwrap(), want);
    session.close().await.unwrap();
    assert!(upstream.push_wire(b"x").is_err());
    assert_eq!(upstream.receive().await.unwrap(), b"");
}

#[tokio::test]
async fn scripted_telnet_alone() {
    let upstream = ScriptedTelnetUpstream::default();
    assert!(!upstream.is_connected());
    assert!(upstream.send(b"early").await.is_err());
    upstream.connect().await.unwrap();
    let events = hooked(&upstream);
    // A subnegotiation with nothing in it is one of option 0.
    upstream.push_wire(&[255, 250, 255, 240, b'A']).unwrap();
    assert_eq!(upstream.receive().await.unwrap(), b"A");
    let seen = events.lock().unwrap().pop().unwrap();
    assert_eq!(seen, (WireEventKind::Negotiation, vec![], "sb".to_owned()));
    assert_eq!(upstream.sent_wire().len(), 0);

    // One that does not end is given up on.
    upstream.push_wire(&[255, 250]).unwrap();
    upstream.push_wire(&[7; MAX_CARRY_BYTES]).unwrap();
    let error = upstream.receive().await.unwrap_err();
    assert!(error.to_string().contains("over the limit"), "{error}");
    upstream.disconnect().await.unwrap();
    upstream.disconnect().await.unwrap();
    assert_eq!(upstream.receive().await.unwrap(), b"");
}

/// Yields what it is given, then `last` over and over.
struct Stub {
    connected: AtomicBool,
    refuse: bool,
    responses: Mutex<VecDeque<Vec<u8>>>,
    last: fn() -> Result<Vec<u8>, TransportError>,
    sent: Mutex<Vec<u8>>,
}

fn stub(responses: &[&[u8]], last: fn() -> Result<Vec<u8>, TransportError>) -> Arc<Stub> {
    Arc::new(Stub {
        connected: AtomicBool::new(false),
        refuse: false,
        responses: Mutex::new(responses.iter().map(|r| r.to_vec()).collect()),
        last,
        sent: Mutex::default(),
    })
}

impl ConnectionTransport for Stub {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        _: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        assert_eq!((host, port), ("h", 23));
        self.connected.store(!self.refuse, Ordering::Relaxed);
        Box::pin(async move {
            if self.refuse {
                return Err(TransportError::Other("nope".into()));
            }
            Ok(())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        self.connected.store(false, Ordering::Relaxed);
        Box::pin(async { Ok(()) })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        self.sent.lock().unwrap().extend(data);
        Box::pin(async { Ok(()) })
    }

    fn receive(&self, _: usize, _: Duration) -> TransportFuture<'_, Vec<u8>> {
        let next = self.responses.lock().unwrap().pop_front();
        Box::pin(async move { next.map_or_else(self.last, Ok) })
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }
}

fn over(transport: Arc<dyn ConnectionTransport>) -> ConnectionTransportUpstream {
    ConnectionTransportUpstream::new(transport, "h", 23, ConnectOptions::default())
}

#[tokio::test]
async fn a_transport_makes_an_upstream() {
    // Two reads that time out do not end it.
    let closed = || {
        Err(TransportClosedError::new("bye", TransportClose::new(CloseInitiator::Remote)).into())
    };
    let transport = stub(&[b"", b"", b"hi"], closed);
    let upstream = over(transport.clone());
    assert!(!upstream.is_connected());
    upstream.connect().await.unwrap();
    assert!(upstream.is_connected());
    upstream.send(b"out").await.unwrap();
    assert_eq!(*transport.sent.lock().unwrap(), b"out");
    assert_eq!(upstream.receive().await.unwrap(), b"hi");
    assert_eq!(upstream.receive().await.unwrap(), b"");
    assert!(!upstream.is_connected());

    let upstream = over(stub(&[], || Err(TransportError::Other("boom".into()))));
    upstream.connect().await.unwrap();
    assert_eq!(upstream.receive().await.unwrap_err().to_string(), "boom");

    let upstream = over(stub(&[], || Ok(Vec::new())));
    upstream.connect().await.unwrap();
    upstream.disconnect().await.unwrap();
    assert_eq!(upstream.receive().await.unwrap(), b"");

    let mut refusing = stub(&[], || Ok(Vec::new()));
    Arc::get_mut(&mut refusing).unwrap().refuse = true;
    let upstream = over(refusing);
    assert_eq!(upstream.connect().await.unwrap_err().to_string(), "nope");
    assert!(!upstream.is_connected());
}

/// A login's secrets are among the options, and what was typed is on the wire.
#[test]
fn debug_output_says_where_and_not_what() {
    let mut options = ConnectOptions::default();
    options.ssh.password = Some("hunter2".into()); // pragma: allowlist secret
    let transport = stub(&[], || Ok(Vec::new()));
    let printed = format!(
        "{:?}",
        ConnectionTransportUpstream::new(transport, "h", 23, options)
    );
    assert!(
        printed.contains("\"h\"") && printed.contains("23"),
        "{printed}"
    );
    assert!(!printed.contains("hunter2"), "{printed}");
    let printed = format!("{:?}", ScriptedTelnetUpstream::default());
    assert!(printed.starts_with("ScriptedTelnetUpstream"), "{printed}");
}

#[tokio::test]
async fn a_session_over_a_telnet_connection() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = ConnectionTransportUpstream::new(
        Arc::new(TelnetTransport::new()),
        address.ip().to_string(),
        address.port(),
        ConnectOptions::default(),
    );
    let session = Hub::new()
        .create_session(SessionOptions::default())
        .unwrap();
    let client = session
        .attach_client(ClientMetadata::new("c"))
        .await
        .unwrap();
    session.connect_upstream(Arc::new(upstream)).await.unwrap();
    let (mut peer, _) = soon(listener.accept()).await.unwrap();
    peer.write_all(b"login: ").await.unwrap();
    assert_eq!(soon(client.receive()).await.unwrap(), b"login: ");

    session.send_to_upstream(b"me\xff").await.unwrap();
    let mut wire = Vec::new();
    while !wire.ends_with(b"me\xff\xff") {
        assert_ne!(soon(peer.read_buf(&mut wire)).await.unwrap(), 0);
    }

    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    session.on_lifecycle(move |phase, _| tell.send(phase).unwrap());
    drop(peer);
    let phase = soon(told.recv()).await.unwrap();
    assert_eq!(phase, SessionLifecycle::UpstreamLost);
    session.close().await.unwrap();
}

proptest! {
    /// Neither the payload nor the answers depend on how the wire is split.
    #[test]
    fn chunking_does_not_matter(
        wire in proptest::collection::vec(
            prop_oneof![Just(255u8), Just(250), Just(240), Just(253), Just(24), Just(1), any::<u8>()],
            0..200,
        ),
        size in 1usize..20,
    ) {
        let run = |chunks: Vec<&[u8]>| {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            runtime.block_on(async {
                let upstream = ScriptedTelnetUpstream::new(Arc::new(wide()));
                upstream.connect().await.unwrap();
                for chunk in chunks {
                    upstream.push_wire(chunk).unwrap();
                }
                let mut payload = Vec::new();
                let read = async {
                    loop {
                        payload.extend(upstream.receive().await.unwrap());
                    }
                };
                tokio::select! {
                    biased;
                    () = read => {}
                    () = std::future::ready(()) => {}
                }
                (payload, upstream.sent_wire().concat())
            })
        };
        let whole = run(vec![&wire]);
        prop_assert_eq!(&whole, &run(wire.chunks(size).collect()));
        prop_assert_eq!(&whole.0, &parse_telnet_buffer(&wire, false).payload);
        // What it says is telnet, and nothing but negotiation.
        let said = parse_telnet_buffer(&whole.1, false);
        prop_assert!(said.payload.is_empty());
        prop_assert_eq!(said.consumed, whole.1.len());
    }

    /// A window size survives its encoding, whatever bytes it is made of.
    #[test]
    fn window_sizes_are_escaped(cols: u16, rows: u16) {
        let policy = DefaultTelnetPolicy { window_size: (cols, rows), ..DefaultTelnetPolicy::default() };
        let reply = policy.on_subnegotiation(31, &[]);
        let size = [cols.to_be_bytes(), rows.to_be_bytes()].concat();
        prop_assert_eq!(&reply[3..reply.len() - 2], &escape_iac(&size)[..]);
    }
}
