// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/worker/{worker_id}/hijack/{hijack_id}/gui/vnc` against real consoles.
//! Ports `bridge_rest_gui_vnc_test.go`, with the close codes of the reference.

#![cfg(test)]

mod server_support;

use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt as _, StreamExt as _};
use provide_uterm::graphical::{Definition, GraphicalError, InMemoryRegistry, Registry, Scope};
use provide_uterm::hub::{
    new_real_clock, ManualClock, RestHijackRequest, SharedClock, SocketError, TermHub, WorkerConn,
    WorkerSocket,
};
use provide_uterm::people::identity_in;
use provide_uterm::server::{seed_graphical_targets, MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::{ConnectorConfig, GraphicalTargetConfig, UtermServerConfig};
use provide_uterm::vnc::DRIVE_FBUR;
use serde_json::{json, Value};
use server_support::{config, golden, object, token, within, TestServer, WORKER_TOKEN};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

type Socket = WebSocketStream<TcpStream>;

/// What a client says before its first message.
const HANDSHAKE: &[u8] = b"RFB 003.008\n\x01\x01";
/// Key `a` goes down.
const KEY: [u8; 8] = [4, 1, 0, 0, 0, 0, 0, 0x61];
/// Asks for the whole of a tiny screen.
const REQUEST: [u8; 10] = [3, 0, 0, 0, 0, 0, 0, 2, 0, 2];
const SESSION: &str = "vm";
const LEASE: &str = "abc123";

struct Silent;

#[async_trait]
impl WorkerSocket for Silent {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }
}

fn target(id: &str, protocol: &str, address: &str, settings: Value) -> GraphicalTargetConfig {
    GraphicalTargetConfig {
        target_id: id.to_owned(),
        tenant_id: "acme".to_owned(),
        protocol: protocol.to_owned(),
        target_address: address.to_owned(),
        config: ConnectorConfig(object(settings)),
        ..GraphicalTargetConfig::default()
    }
}

/// `oper1` of the tenant `acme`, an admin, for only one takes a session over.
fn owner() -> String {
    token("oper1", "admin", json!({"tenant_id": "acme"}))
}

/// A server with a session that `holder` has the lease of.
async fn leased(
    config: UtermServerConfig,
    targets: &[GraphicalTargetConfig],
    holder: Option<&str>,
) -> TestServer {
    leased_by(new_real_clock(), config, targets, holder).await
}

/// [`leased`] by the time of `clock`.
async fn leased_by(
    clock: SharedClock,
    config: UtermServerConfig,
    targets: &[GraphicalTargetConfig],
    holder: Option<&str>,
) -> TestServer {
    let consoles = InMemoryRegistry::new();
    seed_graphical_targets(targets, &consoles).unwrap();
    leased_with(clock, config, Arc::new(consoles), holder).await
}

/// [`leased_by`] with these targets.
async fn leased_with(
    clock: SharedClock,
    mut config: UtermServerConfig,
    consoles: Arc<dyn Registry>,
    holder: Option<&str>,
) -> TestServer {
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&config, clock, |_| {}).unwrap();
    let registry = Arc::new(MemoryRegistry::new());
    let server = ServerBuilder::new(config, core, registry.clone())
        .graphical(consoles)
        .test_mode(false)
        .build();
    let server = TestServer::run(server, registry).await;
    server.add_session_of("acme", SESSION, Some("oper1"), "private");
    let hub = &server.server.state().hub;
    let worker = WorkerConn::new(Silent);
    assert!(hub.register_worker(SESSION, &worker, false).await.is_ok());
    acquire(&server, LEASE, holder).await;
    server
}

async fn acquire(server: &TestServer, lease: &str, holder: Option<&str>) {
    let request = RestHijackRequest {
        owner: "test".to_owned(),
        lease_s: 60,
        hijack_id: lease.to_owned(),
        acquired_by: holder.map(|name| identity_in(Some("acme"), name)),
    };
    let hub = &server.server.state().hub;
    assert!(hub.try_acquire_rest_hijack(SESSION, request).await.is_ok());
}

fn path(target: &str) -> String {
    format!("/worker/{SESSION}/hijack/{LEASE}/gui/vnc?target_id={target}")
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

async fn refusal(server: &TestServer, path: &str, caller: &str) -> (u16, String) {
    let mut socket = server.websocket(path, caller).await.unwrap();
    close_of(&mut socket).await
}

fn policy(reason: &str) -> (u16, String) {
    (1008, reason.to_owned())
}

fn unavailable() -> (u16, String) {
    (1013, "upstream unavailable".to_owned())
}

#[tokio::test]
async fn only_the_holder_of_the_lease_gets_near() {
    let server = leased(config(), &[], Some("oper1")).await;
    let refused = server.websocket(&path("x"), "").await.unwrap_err();
    assert_eq!(refused.0, 401);
    let refused = server.websocket(&path("x"), WORKER_TOKEN).await;
    assert_eq!(refused.unwrap_err().0, 401);
    // No handshake, no route.
    let reply = server.get(&path("x"), &owner()).await;
    assert_eq!(reply.status, 404);

    let viewer = token("oper1", "viewer", json!({"tenant_id": "acme"}));
    let denied = refusal(&server, &path("x"), &viewer).await;
    assert_eq!(denied, policy("insufficient privileges"));
    for (wrong, why) in [
        ("vm/hijack/ffff", "invalid or expired hijack session"),
        ("else/hijack/abc123", "invalid or expired hijack session"),
    ] {
        let denied = refusal(&server, &format!("/worker/{wrong}/gui/vnc"), &owner()).await;
        assert_eq!(denied, policy(why));
    }
    for role in ["operator", "admin"] {
        let other = token("oper2", role, json!({"tenant_id": "acme"}));
        let denied = refusal(&server, &path("x"), &other).await;
        assert_eq!(denied, policy("hijack lease not owned by caller"));
    }
    for bad in [
        "/worker/a%20b/hijack/abc/gui/vnc",
        "/worker/vm/hijack/XYZ/gui/vnc",
    ] {
        let refused = server.websocket(bad, &owner()).await.unwrap_err();
        assert_eq!(refused.0, 422, "{bad}");
    }
}

#[tokio::test]
async fn a_lease_nobody_holds_is_not_enough() {
    let server = leased(config(), &[], None).await;
    // An operator who may not take the session over, with the lease's id.
    let other = token("oper2", "operator", json!({"tenant_id": "acme"}));
    let denied = refusal(&server, &path("x"), &other).await;
    assert_eq!(denied, policy("insufficient privileges"));
    let owner = refusal(&server, &path("x"), &owner()).await;
    assert_eq!(owner, unavailable());
}

/// A port nothing listens on.
async fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

#[tokio::test]
async fn consoles_out_of_reach_all_look_alike() {
    let (listener, console) = console().await;
    let mut foreign = target("foreign", "rfb", &console, json!({}));
    foreign.tenant_id = "other".to_owned();
    let dead = format!("127.0.0.1:{}", closed_port().await);
    let targets = [
        foreign,
        target("memory", "memory", "", json!({})),
        target("dead", "rfb", &dead, json!({})),
        target(
            "deadvm",
            "litevirt",
            &dead,
            json!({"insecure_no_tls": true}),
        ),
        target("metadata", "rfb", "169.254.169.254:5900", json!({})),
        target("metadata6", "rfb", "[fd00:ec2::254]:5900", json!({})),
        target(
            "plainvm",
            "litevirt",
            "192.0.2.1:1",
            json!({"insecure_no_tls": true}),
        ),
    ];
    let server = leased(config(), &targets, Some("oper1")).await;
    for id in [
        "",
        "%20",
        "missing",
        "foreign",
        "memory",
        "dead",
        "deadvm",
        "metadata",
        "metadata6",
        "plainvm",
    ] {
        let refused = refusal(&server, &path(id), &owner()).await;
        assert_eq!(refused, unavailable(), "{id}");
    }
    // A caller without a tenant has no targets.
    let server = leased(config(), &targets, None).await;
    let alone = token("oper1", "admin", json!({}));
    assert_eq!(refusal(&server, &path("dead"), &alone).await, unavailable());
    let none = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
    assert!(none.is_err(), "another tenant's console was dialled");
}

#[tokio::test]
async fn private_addresses_can_be_ruled_out() {
    let (listener, console) = console().await;
    let mut strict = config();
    strict.security.block_private_connector_targets = true;
    let targets = [target("x", "rfb", &console, json!({}))];
    let server = leased(strict, &targets, Some("oper1")).await;
    assert_eq!(refusal(&server, &path("x"), &owner()).await, unavailable());
    let none = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
    assert!(none.is_err());
}

async fn console() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    (listener, address)
}

async fn hear(console: &mut TcpStream, length: usize) -> Vec<u8> {
    let mut heard = vec![0; length];
    within(console.read_exact(&mut heard)).await.unwrap();
    heard
}

async fn binary(socket: &mut Socket) -> Vec<u8> {
    match within(socket.next()).await {
        Some(Ok(Message::Binary(data))) => data.to_vec(),
        other => panic!("expected bytes, got {other:?}"),
    }
}

/// A viewer at a console, past the handshake.
async fn watching() -> (TestServer, Socket, TcpStream) {
    watching_by(new_real_clock()).await
}

/// [`watching`] by the time of `clock`.
async fn watching_by(clock: SharedClock) -> (TestServer, Socket, TcpStream) {
    let (listener, address) = console().await;
    let targets = [target("x", "rfb", &address, json!({}))];
    let server = leased_by(clock, config(), &targets, Some("oper1")).await;
    let mut socket = server.websocket(&path("x"), &owner()).await.unwrap();
    let (mut console, _) = within(listener.accept()).await.unwrap();
    console.write_all(b"RFB 003.008\n").await.unwrap();
    assert_eq!(binary(&mut socket).await, b"RFB 003.008\n");
    socket
        .send(Message::Binary(HANDSHAKE.into()))
        .await
        .unwrap();
    assert_eq!(hear(&mut console, HANDSHAKE.len()).await, HANDSHAKE);
    (server, socket, console)
}

#[tokio::test]
async fn a_console_is_relayed_both_ways() {
    let (_server, mut socket, mut console) = watching().await;
    // As text, one byte a character; what is no byte is left out.
    let key: String = KEY.iter().map(|byte| char::from(*byte)).collect();
    for text in [key.as_str(), "\u{1f600}", ""] {
        socket.send(Message::Text(text.into())).await.unwrap();
    }
    // In two pieces.
    socket
        .send(Message::Binary(KEY[..3].to_vec().into()))
        .await
        .unwrap();
    socket
        .send(Message::Binary(KEY[3..].to_vec().into()))
        .await
        .unwrap();
    assert_eq!(hear(&mut console, 16).await, [KEY, KEY].concat());
    // The first request starts the relay asking on its own.
    socket
        .send(Message::Binary(REQUEST.to_vec().into()))
        .await
        .unwrap();
    assert_eq!(hear(&mut console, 10).await, REQUEST);
    for _ in 0..3 {
        assert_eq!(hear(&mut console, 10).await, DRIVE_FBUR);
    }
    console.write_all(b"pixels").await.unwrap();
    assert_eq!(binary(&mut socket).await, b"pixels");
    drop(console);
    assert_eq!(close_of(&mut socket).await, (1000, "eof".to_owned()));
}

/// Targets that are found just when the session of [`SESSION`] is deleted.
struct Deleting(InMemoryRegistry, OnceLock<TermHub>);

impl Registry for Deleting {
    fn get(&self, scope: &Scope, id: &str) -> Result<Option<Definition>, GraphicalError> {
        if let Some(hub) = self.1.get() {
            hub.registry().end_session(SESSION);
        }
        self.0.get(scope, id)
    }

    fn list(&self, scope: &Scope) -> Result<Vec<Definition>, GraphicalError> {
        self.0.list(scope)
    }

    fn create(&self, scope: &Scope, target: &Definition) -> Result<Definition, GraphicalError> {
        self.0.create(scope, target)
    }

    fn update(&self, scope: &Scope, target: &Definition) -> Result<Definition, GraphicalError> {
        self.0.update(scope, target)
    }

    fn delete(&self, scope: &Scope, id: &str) -> Result<(), GraphicalError> {
        self.0.delete(scope, id)
    }

    fn add_static(&self, target: &Definition) -> Result<(), GraphicalError> {
        self.0.add_static(target)
    }
}

#[tokio::test]
async fn a_deleted_session_ends_its_consoles() {
    let ended = (1000, "session ended".to_owned());
    let (server, mut socket, mut console) = watching().await;
    let state = server.server.state();
    state.remove_session(SESSION).await.unwrap();
    assert_eq!(close_of(&mut socket).await, ended);
    dropped(&mut console).await;

    // Deleted while the console is dialled, it gets none either.
    let row = &golden("guiroutes")["deleted_while_dialled"];
    let (listener, address) = self::console().await;
    let targets = Arc::new(Deleting(InMemoryRegistry::new(), OnceLock::new()));
    let seeds = [
        target("x", "rfb", &address, json!({})),
        target("m", "memory", "", json!({})),
    ];
    seed_graphical_targets(&seeds, &*targets).unwrap();
    let server = leased_with(new_real_clock(), config(), targets.clone(), Some("oper1")).await;
    let hub = server.server.state().hub.clone();
    assert!(targets.1.set(hub.clone()).is_ok());
    assert_eq!(refusal(&server, &path("x"), &owner()).await, ended);
    for target in ["m", "x"] {
        let attach = format!("/worker/{SESSION}/gui/attach");
        let body = json!({"target_id": target});
        let reply = server.send("POST", &attach, &owner(), Some(&body)).await;
        assert_eq!(reply.status, row["status"], "{target}: {}", reply.body);
        assert_eq!(reply.json(), row["response"], "{target}");
        let attached = hub.registry().graphical_session(SESSION).is_some();
        assert_eq!(attached, row["attached_afterwards"], "{target}");
    }
    drop(listener);
}

/// A console whose picture stands still is dropped at once, not when it next has
/// something to show.
async fn dropped(console: &mut TcpStream) {
    let mut rest = Vec::new();
    // An end or a reset; not silence.
    let ended = timeout(Duration::from_secs(3), console.read_to_end(&mut rest)).await;
    assert!(ended.is_ok(), "the connection is still there");
    assert!(rest.is_empty(), "{rest:?}");
}

#[tokio::test]
async fn a_viewer_who_leaves_ends_the_connection() {
    for politely in [true, false] {
        let (server, mut socket, mut console) = watching().await;
        if politely {
            assert!(socket.close(None).await.is_ok());
        }
        drop(socket);
        dropped(&mut console).await;
        // Nothing of it holds up the server either.
        let stopped = timeout(Duration::from_secs(3), server.stop()).await;
        assert!(stopped.is_ok(), "politely: {politely}");
    }
}

#[tokio::test]
async fn a_message_that_cannot_be_followed_ends_the_relay() {
    let (_server, mut socket, _console) = watching().await;
    socket
        .send(Message::Binary(vec![0x99].into()))
        .await
        .unwrap();
    assert_eq!(close_of(&mut socket).await.0, 1000);
}

async fn say(socket: &mut Socket, message: &[u8]) {
    let message = Message::Binary(message.to_vec().into());
    socket.send(message).await.unwrap();
}

/// Each key, click and paste is asked about, not once a while.
#[tokio::test]
async fn nobody_types_once_the_lease_has_ended() {
    let click = [5, 1, 0, 3, 0, 4];
    let paste = [6, 0, 0, 0, 0, 0, 0, 2, b'h', b'i'];
    for ending in ["released", "expired", "taken over", "worker gone"] {
        for input in [&KEY[..], &click, &paste] {
            let clock = Arc::new(ManualClock::new(new_real_clock().wall()));
            clock.set_step(0.0);
            let shared = Arc::<ManualClock>::clone(&clock);
            let (server, mut socket, mut console) = watching_by(shared).await;
            let hub = &server.server.state().hub;
            match ending {
                "released" => {
                    assert!(hub.release_rest_hijack(SESSION, LEASE).await.is_ok());
                }
                "expired" => clock.set_monotonic(1e6),
                "taken over" => {
                    assert!(hub.release_rest_hijack(SESSION, LEASE).await.is_ok());
                    acquire(&server, "def456", Some("oper2")).await;
                }
                _ => assert!(hub.disconnect_worker(SESSION).await.unwrap()),
            }
            say(&mut socket, input).await;
            say(&mut socket, &REQUEST).await;
            // The input was dropped, and looking still works.
            let heard = hear(&mut console, 10).await;
            assert_eq!(heard, REQUEST, "{ending}: {input:?}");
            console.write_all(b"pixels").await.unwrap();
            assert_eq!(binary(&mut socket).await, b"pixels", "{ending}");
        }
    }
}

/// Presses `a`, shift and a button, and lets go of `b`.
async fn press(socket: &mut Socket, console: &mut TcpStream) {
    let shift = [4, 1, 0, 0, 0, 0, 0xFF, 0xE1];
    let b = [[4, 1, 0, 0, 0, 0, 0, 0x62], [4, 0, 0, 0, 0, 0, 0, 0x62]].concat();
    let pressed = [&KEY[..], &shift, &b, &[5, 1, 0, 9, 0, 9, 5, 5, 0, 3, 1, 4]].concat();
    say(socket, &pressed).await;
    assert_eq!(hear(console, pressed.len()).await, pressed);
}

/// What lets go of all that [`press`] pressed, the pointer where it was.
const LET_GO: [u8; 22] = [
    4, 0, 0, 0, 0, 0, 0, 0x61, 4, 0, 0, 0, 0, 0, 0xFF, 0xE1, 5, 0, 0, 3, 1, 4,
];

#[tokio::test]
async fn what_was_pressed_is_let_go_of_when_the_lease_ends() {
    let (server, mut socket, mut console) = watching().await;
    press(&mut socket, &mut console).await;
    let hub = &server.server.state().hub;
    assert!(hub.release_rest_hijack(SESSION, LEASE).await.is_ok());
    // The viewer says nothing more.
    assert_eq!(hear(&mut console, LET_GO.len()).await, LET_GO);
    // His own letting go comes too late, and the relay does so once.
    say(&mut socket, &LET_GO).await;
    say(&mut socket, &REQUEST).await;
    assert_eq!(hear(&mut console, 10).await, REQUEST);
}

#[tokio::test]
async fn what_was_pressed_is_let_go_of_when_the_viewer_leaves() {
    for politely in [true, false] {
        let (_server, mut socket, mut console) = watching().await;
        press(&mut socket, &mut console).await;
        if politely {
            socket.close(None).await.unwrap();
        }
        drop(socket);
        assert_eq!(hear(&mut console, LET_GO.len()).await, LET_GO);
        dropped(&mut console).await;
    }
}

/// A console that is still drawing hears all that the viewer did last, and then
/// an orderly end: a reset would throw away what it has not read yet.
#[tokio::test]
async fn a_console_that_is_drawing_hears_the_last_of_it() {
    let up = [4, 0, 0, 0, 0, 0, 0, 0x61];
    for (lets_go_himself, politely) in [(true, true), (true, false), (false, true), (false, false)]
    {
        let (_server, mut socket, console) = watching().await;
        let (mut console, mut picture) = console.into_split();
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let pixels = vec![7; 65_536];
        let drawing = tokio::spawn(async move {
            // To the very end it draws, faster than it reads.
            while stopped.try_recv().is_err() && picture.write_all(&pixels).await.is_ok() {}
        });
        // The picture is on its way, and more than fits.
        assert_ne!(binary(&mut socket).await.len(), 0);
        say(&mut socket, &KEY).await;
        let mut heard = vec![0; KEY.len()];
        within(console.read_exact(&mut heard)).await.unwrap();
        if lets_go_himself {
            say(&mut socket, &up).await;
        }
        if politely {
            let _ = socket.close(None).await;
        }
        drop(socket);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let ended = timeout(Duration::from_secs(3), console.read_to_end(&mut heard)).await;
        assert!(ended.is_ok_and(|ended| ended.is_ok()), "{politely}");
        assert_eq!(heard, [KEY, up].concat(), "{lets_go_himself}, {politely}");
        let _ = stop.send(());
        drop(console);
        within(drawing).await.unwrap();
    }
}

#[tokio::test]
async fn the_server_does_not_wait_for_viewers() {
    let (server, mut socket, _console) = watching().await;
    let closing = tokio::spawn(async move { close_of(&mut socket).await });
    server.stop().await;
    assert_eq!(closing.await.unwrap().0, 1012);
}

#[tokio::test]
async fn an_unverified_certificate_is_not_enough() {
    let key = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![key.cert.der().clone()], key.signing_key.into())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let (listener, address) = console().await;
    let shaken = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        acceptor.accept(stream).await.is_ok()
    });
    let targets = [target(
        "x",
        "rfb",
        &format!("rfbs://{address}"),
        json!({"tls_insecure": true}),
    )];
    let server = leased(config(), &targets, Some("oper1")).await;
    assert_eq!(refusal(&server, &path("x"), &owner()).await, unavailable());
    assert!(!within(shaken).await.unwrap());
}

/// The one message of the console service.
#[derive(Clone, PartialEq, prost::Message)]
struct Chunk {
    #[prost(bytes = "vec", tag = "1")]
    data: Vec<u8>,
}

/// A console on another host: it greets, then passes on what it hears.
#[derive(Clone)]
struct Litevirt(mpsc::UnboundedSender<(String, Vec<u8>)>);

type Chunks =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<Chunk, tonic::Status>> + Send>>;

impl tonic::server::StreamingService<Chunk> for Litevirt {
    type Response = Chunk;
    type ResponseStream = Chunks;
    type Future = std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<tonic::Response<Chunks>, tonic::Status>> + Send,
        >,
    >;

    fn call(&mut self, request: tonic::Request<tonic::Streaming<Chunk>>) -> Self::Future {
        let heard = self.0.clone();
        let vm = request.metadata().get("x-vm-name").unwrap();
        let vm = vm.to_str().unwrap().to_owned();
        let mut input = request.into_inner();
        tokio::spawn(async move {
            while let Ok(Some(chunk)) = input.message().await {
                let _ = heard.send((vm.clone(), chunk.data));
            }
        });
        let greeting = Chunk {
            data: b"RFB 003.008\n".to_vec(),
        };
        let greeting = futures_util::stream::iter([Ok(greeting)]);
        let greeting: Chunks = Box::pin(greeting.chain(futures_util::stream::pending()));
        Box::pin(async move { Ok(tonic::Response::new(greeting)) })
    }
}

impl tonic::server::NamedService for Litevirt {
    const NAME: &'static str = "litevirt.v1.LiteVirt";
}

impl tower::Service<axum::http::Request<tonic::body::Body>> for Litevirt {
    type Response = axum::http::Response<tonic::body::Body>;
    type Error = std::convert::Infallible;
    type Future = std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>,
    >;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: axum::http::Request<tonic::body::Body>) -> Self::Future {
        let service = self.clone();
        Box::pin(async move {
            let codec = tonic_prost::ProstCodec::default();
            Ok(tonic::server::Grpc::new(codec)
                .streaming(service, request)
                .await)
        })
    }
}

#[tokio::test]
async fn a_litevirt_console_is_relayed_message_by_message() {
    let (listener, address) = console().await;
    let (heard, mut hears) = mpsc::unbounded_channel();
    let incoming = tonic::transport::server::TcpIncoming::from(listener);
    let serving = tonic::transport::Server::builder()
        .add_service(Litevirt(heard))
        .serve_with_incoming(incoming);
    tokio::spawn(serving);
    let settings = json!({"insecure_no_tls": true, "vm_name": "vm-7"});
    let targets = [target("x", "litevirt", &address, settings)];
    let server = leased(config(), &targets, Some("oper1")).await;
    let mut socket = server.websocket(&path("x"), &owner()).await.unwrap();
    assert_eq!(binary(&mut socket).await, b"RFB 003.008\n");
    let all = [HANDSHAKE, &KEY, &REQUEST].concat();
    for piece in all.chunks(5) {
        socket
            .send(Message::Binary(piece.to_vec().into()))
            .await
            .unwrap();
    }
    // However it was cut, a message arrives in one piece.
    for expected in [&HANDSHAKE[..12], &[1], &[1], &KEY, &REQUEST, &DRIVE_FBUR] {
        let (vm, message) = within(hears.recv()).await.unwrap();
        assert_eq!((vm.as_str(), message.as_slice()), ("vm-7", expected));
    }
}
