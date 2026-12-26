// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! PAM logins, from the socket `pam_uterm.so` writes to down to the server
//! they are relayed to. Ports `server_pam_test.go`, `server_pam_tunnel_test.go`
//! and the reference's owner hook tests. Which login is which session is
//! tested next to the code.

#![cfg(test)]
#![cfg(unix)]

mod server_support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse as _;
use axum::Router;
use futures_util::StreamExt as _;
use provide_uterm::controlchannel::Chunk;
use provide_uterm::hub::{BrowserConn, BrowserSocket, Role, SocketError, WorkerConn, WorkerSocket};
use provide_uterm::server::{FrameReader, RegistryError, SessionRegistry as _};
use provide_uterm::serverauth::{build_webhook_signature, verify_webhook_signature};
use provide_uterm::serverconfig::{CaptureOwner, EgressProxy, PamMode, Secret, UtermServerConfig};
use serde_json::{json, Value};
use server_support::{config, object, token, within, TestServer};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, UnixStream};

const EVENTS: &str = "/api/pam-events";
const SECRET: &str = "owner-hook-secret-of-forty-characters-ok"; // pragma: allowlist secret

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let wait = async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let done = tokio::time::timeout(server_support::WAIT, wait).await;
    assert!(done.is_ok(), "never: {what}");
}

/// A server that listens for logins in a directory of its own.
struct Host {
    server: TestServer,
    directory: TempDir,
}

impl Host {
    async fn start(change: impl FnOnce(&mut UtermServerConfig)) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config();
        let socket = directory.path().join("pam.sock");
        config.pam.notify_socket = Some(socket.to_str().unwrap().to_owned());
        config.pam.auto_session = true;
        config.pam.require_peer_uids = Some(vec![rustix::process::geteuid().as_raw()]);
        change(&mut config);
        let server = TestServer::start(config).await;
        until("the socket is there", || socket.exists()).await;
        Self { server, directory }
    }

    fn path(&self, name: &str) -> String {
        self.directory
            .path()
            .join(name)
            .to_str()
            .unwrap()
            .to_owned()
    }

    async fn tell(&self, event: Value) {
        let mut stream = UnixStream::connect(self.path("pam.sock")).await.unwrap();
        stream
            .write_all(event.to_string().as_bytes())
            .await
            .unwrap();
        stream.write_all(b"\n").await.unwrap();
        stream.shutdown().await.unwrap();
    }

    async fn called(&self, call: &str) {
        let calls = || self.server.registry.calls();
        until(call, || calls().iter().any(|one| one.starts_with(call))).await;
    }

    async fn session(&self, id: &str) -> Value {
        self.called(&format!("create {id}")).await;
        // The call is noted before it takes effect.
        let mut found = self.server.registry.definition(id).await;
        while found.is_none() {
            tokio::task::yield_now().await;
            found = self.server.registry.definition(id).await;
        }
        let found = found.unwrap();
        json!({
            "display_name": found.display_name,
            "connector_type": found.connector_type,
            "connector_config": serde_json::to_value(&found.connector_config.0).unwrap(),
            "input_mode": found.input_mode.as_str(),
            "auto_start": found.auto_start,
            "ephemeral": found.ephemeral,
            "tags": found.tags,
            "owner": found.owner,
            "visibility": found.visibility.as_str(),
        })
    }
}

fn login(event: &str) -> Value {
    json!({"event": event, "username": "ada", "tty": "/dev/pts/3", "pid": 4242, "mode": "notify"})
}

#[tokio::test]
async fn a_login_is_a_session_until_it_ends() {
    let host = Host::start(|config| {
        config.pam.auto_session_command = "/bin/zsh".to_owned();
    })
    .await;
    host.tell(login("open")).await;
    assert_eq!(
        host.session("pam-ada-3").await,
        json!({
            "display_name": "ada (/dev/pts/3)",
            "connector_type": "pty",
            "connector_config": {"command": "/bin/zsh", "username": "ada", "inject": false},
            "input_mode": "hijack",
            "auto_start": true,
            "ephemeral": false,
            "tags": ["pam", "notify", "ada"],
            "owner": null,
            "visibility": "operator",
        })
    );
    host.tell(login("close")).await;
    host.called("delete pam-ada-3").await;
    assert!(host.server.registry.definition("pam-ada-3").await.is_none());
    // Not an event, and not the end of the listener.
    host.tell(json!({"event": "weird", "username": "ada"}))
        .await;
    host.tell(json!([])).await;
    host.tell(login("open")).await;
    let calls = || host.server.registry.calls();
    until("another", || calls().len() == 3).await;
    let socket = host.path("pam.sock");
    host.server.stop().await;
    assert!(!Path::new(&socket).exists());
}

#[tokio::test]
async fn a_registry_that_fails_does_not_stop_the_listener() {
    let host = Host::start(|config| config.pam.auto_session_command = String::new()).await;
    let failure = RegistryError::Internal("broken".to_owned());
    host.server.registry.fail_next(failure.clone());
    host.tell(login("open")).await;
    host.called("create").await;
    assert!(host.server.registry.definition("pam-ada-3").await.is_none());
    host.server.registry.fail_next(failure);
    host.tell(login("close")).await;
    host.called("delete").await;
    let mut other = login("open");
    other["tty"] = "tty1".into();
    host.tell(other).await;
    let session = host.session("pam-ada-tty1").await;
    assert_eq!(session["connector_config"]["command"], "/bin/bash");
}

#[tokio::test]
async fn sessions_are_only_made_when_asked_for() {
    let host = Host::start(|config| config.pam.auto_session = false).await;
    host.tell(login("open")).await;
    // Only the close shows that the open is behind us.
    tokio::time::sleep(Duration::from_millis(100)).await;
    host.tell(login("close")).await;
    host.called("delete").await;
    assert_eq!(host.server.registry.calls(), ["delete pam-ada-3"]);
}

fn capture(pid: i64, socket: &str) -> Value {
    json!({
        "event": "open", "username": "ada", "tty": "/dev/pts/3", "pid": pid,
        "mode": "capture", "capture_socket": socket,
    })
}

#[tokio::test]
async fn capture_sockets_are_confined_to_their_directory() {
    let host = Host::start(|config| {
        config.pam.mode = PamMode::Capture;
        config.pam.auto_session = false;
    })
    .await;
    let outside = tempfile::tempdir().unwrap();
    let elsewhere = outside.path().join("x.sock");
    std::os::unix::fs::symlink(&elsewhere, host.path("dangling.sock")).unwrap();
    std::fs::write(&elsewhere, "").unwrap();
    std::os::unix::fs::symlink(&elsewhere, host.path("link.sock")).unwrap();
    std::os::unix::fs::symlink(outside.path(), host.path("sub")).unwrap();
    let outside = [
        "/etc/evil.sock".to_owned(),
        "relative.sock".to_owned(),
        host.path("../x.sock"),
        host.path("link.sock"),
        host.path("sub/y.sock"),
        host.path("missing/y.sock"),
        String::new(),
    ];
    for (pid, socket) in outside.iter().enumerate() {
        host.tell(capture(pid.try_into().unwrap(), socket)).await;
    }
    host.tell(capture(77, &host.path("uterm-cap-77.sock")))
        .await;
    host.called("create").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let calls = host.server.registry.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let id = calls[0].strip_prefix("create ").unwrap();
    assert!(id.starts_with("pam-ada-capture-77-"), "{id}");
    let session = host.session(id).await;
    assert_eq!(session["connector_type"], "pty_capture");
    let socket = json!({"socket_path": host.path("uterm-cap-77.sock")});
    assert_eq!(session["connector_config"], socket);
    assert_eq!(session["display_name"], "ada (/dev/pts/3) [live]");
    assert_eq!(session["tags"], json!(["pam", "capture", "ada"]));
    assert_eq!(
        (&session["owner"], &session["input_mode"]),
        (&json!("ada"), &json!("hijack"))
    );

    // The close does not say the terminal, and finds the session all the same.
    let close = json!({"event": "close", "username": "ada", "pid": 77, "mode": "capture"});
    host.tell(close).await;
    host.called(&format!("delete {id}")).await;
}

/// A plain HTTP service on loopback.
async fn service(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

/// An owner service that answers with `answer` and the nonce it was asked
/// with, signed with `secret`.
async fn owner_service(answer: Value, secret: &'static str) -> (String, Arc<Mutex<Vec<Value>>>) {
    owner_service_padded(answer, secret, 0).await
}

/// [`owner_service`], with blanks after the answer up to `length` bytes.
async fn owner_service_padded(
    answer: Value,
    secret: &'static str,
    length: usize,
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let asked: Arc<Mutex<Vec<Value>>> = Arc::default();
    let questions = Arc::clone(&asked);
    let answer = move |headers: HeaderMap, body: Bytes| async move {
        let header = |name: &str| headers.get(name).map(|value| value.to_str().unwrap());
        let timestamp = header("x-uterm-timestamp").unwrap();
        let now = timestamp.parse().unwrap();
        let signature = header("x-uterm-signature");
        assert!(verify_webhook_signature(
            SECRET,
            &body,
            signature,
            Some(timestamp),
            now
        ));
        let question: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(header("x-uterm-nonce"), question["nonce"].as_str());
        let mut answer = answer.clone();
        answer["nonce"] = question["nonce"].clone();
        questions.lock().unwrap().push(question);
        let mut answer = answer.to_string();
        answer.extend(std::iter::repeat_n(
            ' ',
            length.saturating_sub(answer.len()),
        ));
        let signature = build_webhook_signature(secret, answer.as_bytes(), timestamp);
        let headers = [
            ("x-uterm-signature", signature),
            ("x-uterm-timestamp", timestamp.to_owned()),
        ];
        (headers, answer).into_response()
    };
    (service(Router::new().fallback(answer)).await, asked)
}

async fn hooked(url: String) -> Host {
    Host::start(|config| {
        config.pam.mode = PamMode::Capture;
        config.pam.capture_owner = CaptureOwner::Hook;
        config.pam.capture_owner_hook_url = Some(url);
        config.pam.capture_owner_hook_secret = Some(Secret::new(SECRET.to_owned()));
        config.pam.capture_owner_hook_timeout_s = 5.0;
    })
    .await
}

#[tokio::test]
async fn a_service_may_say_whose_login_it_is() {
    let answer = json!({"owner": "ada@example.org", "visibility": "private"});
    // As long as an answer may be.
    let (url, asked) = owner_service_padded(answer, SECRET, 1024 * 1024).await;
    let host = hooked(url).await;
    host.tell(capture(77, &host.path("uterm-cap-77.sock")))
        .await;
    host.called("update").await;
    let calls = host.server.registry.calls();
    let id = calls[0].strip_prefix("create ").unwrap();
    until("the owner is set", || {
        host.server
            .server
            .state()
            .metrics
            .get("pam_capture_owner_hook_success_total")
            == 1
    })
    .await;
    let session = host.session(id).await;
    assert_eq!(session["owner"], "ada@example.org");
    assert_eq!(session["visibility"], "private");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["session_id"], id);
    assert_eq!(asked[0]["action"], "capture_owner");
    assert_eq!(asked[0]["adopted"], false);
    assert_eq!(asked[0]["login"]["username"], "ada");
}

#[tokio::test]
async fn an_owner_service_that_cannot_be_trusted_changes_nothing() {
    let refusing = Router::new().fallback(|| async { StatusCode::FORBIDDEN });
    let (forged, _) = owner_service(json!({"owner": "eve"}), "another").await;
    let (public, _) = owner_service(json!({"visibility": "public"}), SECRET).await;
    let (endless, _) =
        owner_service_padded(json!({"owner": "ada"}), SECRET, (1024 * 1024) + 1).await;
    for url in [
        service(refusing).await,
        forged,
        public,
        endless,
        // The cloud's metadata.
        "https://169.254.169.254/owner".to_owned(),
    ] {
        let host = hooked(url.clone()).await;
        host.tell(capture(77, &host.path("uterm-cap-77.sock")))
            .await;
        let metrics = &host.server.server.state().metrics;
        until(&url, || {
            metrics.get("pam_capture_owner_hook_failed_total") == 1
        })
        .await;
        let calls = host.server.registry.calls();
        assert_eq!(calls.len(), 1, "{url}: {calls:?}");
        let id = calls[0].strip_prefix("create ").unwrap();
        assert_eq!(host.session(id).await["owner"], Value::Null);
    }
}

/// A connection of the hub that writes down what it is sent.
#[derive(Clone, Default)]
struct Notes(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl BrowserSocket for Notes {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.0.lock().unwrap().push(payload.to_owned());
        Ok(())
    }
}

#[async_trait]
impl WorkerSocket for Notes {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        BrowserSocket::send_text(self, payload).await
    }
}

impl Notes {
    /// The terminal's bytes; what is typed reaches a worker as such too.
    fn text(&self) -> String {
        let mut reader = FrameReader::new(1 << 20);
        let mut text = String::new();
        for message in self.0.lock().unwrap().iter() {
            for chunk in reader.read(message).unwrap() {
                if let Chunk::Data(data) = chunk {
                    text.push_str(&data);
                }
            }
        }
        text
    }
}

/// The far server, and a host that relays to it.
async fn relayed(change: impl FnOnce(&mut UtermServerConfig)) -> (TestServer, Host) {
    let mut there = config();
    // It answers with the address it was asked at.
    there.server.public_base_url = String::new();
    let far = TestServer::start(there).await;
    let url = far.base_url.clone();
    let host = Host::start(|config| {
        config.pam.relay_url = Some(format!("{url}/"));
        let relay = token("relay", "operator", json!({}));
        config.pam.relay_token = Some(Secret::new(relay));
        change(config);
    })
    .await;
    (far, host)
}

/// A proxy whose only destination is `far`, by whatever name. It keeps what it
/// was asked for, and whether it was told who asks.
async fn proxy_to(far: &TestServer) -> (String, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let far = far.base_url.strip_prefix("http://").unwrap().to_owned();
    let noted = Arc::clone(&asked);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (far, noted) = (far.clone(), Arc::clone(&noted));
            tokio::spawn(async move {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(stream.read_u8().await.unwrap());
                }
                let text = String::from_utf8(head.clone()).unwrap();
                let line = text.lines().next().unwrap();
                let lower = text.to_ascii_lowercase();
                let named = lower.contains("proxy-authorization: basic dtpwqhc=\r\n");
                noted.lock().unwrap().push(format!("{line} {named}"));
                let mut far = tokio::net::TcpStream::connect(far).await.unwrap();
                if text.starts_with("CONNECT ") {
                    let ready = b"HTTP/1.1 200 Connection established\r\n\r\n";
                    stream.write_all(ready).await.unwrap();
                } else {
                    // The server reads the absolute form as well.
                    far.write_all(&head).await.unwrap();
                }
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut far).await;
            });
        }
    });
    (address, asked)
}

/// Neither the events nor the terminal have another way out than the proxy: no
/// address is known here for the far server's name.
#[tokio::test]
async fn a_login_is_relayed_through_the_egress_proxy() {
    let mut there = config();
    there.server.public_base_url = String::new();
    let far = TestServer::start(there).await;
    let (proxy, asked) = proxy_to(&far).await;
    let host = Host::start(|config| {
        config.pam.relay_url = Some("http://far.invalid".to_owned());
        let relay = token("relay", "operator", json!({}));
        config.pam.relay_token = Some(Secret::new(relay));
        let proxy = EgressProxy::parse(&format!("http://u:p%40w@{proxy}"));
        config.security.egress_proxy_url = Some(proxy.unwrap());
    })
    .await;
    host.tell(login("open")).await;
    let _ = watch(&far).await;
    let asked = asked.lock().unwrap().clone();
    let is_tunnel = |line: &&String| *line == "CONNECT far.invalid:80 HTTP/1.1 true";
    assert_eq!(asked.iter().filter(is_tunnel).count(), 1, "{asked:?}");
    assert!(
        asked.iter().all(|line| line.ends_with(" true")),
        "{asked:?}"
    );
}

/// Watches the session as the far server shows it: its output, and the
/// tunnel's id.
async fn watch(far: &TestServer) -> (Notes, String) {
    let hub = &far.server.state().hub;
    until("the tunnel is served", || hub.registry().len() == 1).await;
    let calls = far.registry.calls();
    let id = calls
        .iter()
        .find_map(|call| call.strip_prefix("create tunnel-"));
    let id = format!("tunnel-{}", id.unwrap());
    let screen = Notes::default();
    let conn = BrowserConn::new(screen.clone());
    let registered = hub.register_browser(&id, &conn, Role::Admin, false).await;
    assert!(registered.is_ok());
    (screen, id)
}

#[tokio::test]
async fn a_relayed_login_can_be_watched_and_used_from_afar() {
    let (far, host) = relayed(|_| {}).await;
    let near = &host.server.server.state().hub;
    host.tell(login("open")).await;
    let _ = host.session("pam-ada-3").await;
    let shell = Notes::default();
    let worker = WorkerConn::new(shell.clone());
    assert!(near
        .register_worker("pam-ada-3", &worker, false)
        .await
        .is_ok());
    let (screen, id) = watch(&far).await;
    // The event got there too.
    let sessions = far.registry.calls();
    assert!(
        sessions.contains(&"create pam-ada-3".to_owned()),
        "{sessions:?}"
    );

    until("the bridge listens", || {
        near.browser_count("pam-ada-3") == 1
    })
    .await;
    let output = object(json!({"type": "term", "data": "h\u{e9}llo", "ts": 1.0}));
    assert!(near.broadcast("pam-ada-3", &output).await.is_ok());
    until("the output arrives", || screen.text() == "h\u{e9}llo").await;
    // Among it what would be the header of a frame, and of another channel.
    let typed = ["l\u{e9}s\r", "x", "\x02\0GET / HTTP/1.1\r\n", "\x01\x01"];
    for text in typed {
        let input = object(json!({"type": "input", "data": text}));
        assert!(far.server.state().hub.send_worker(&id, &input, None).await);
    }
    until("the input arrives", || shell.text() == typed.concat()).await;

    host.tell(login("close")).await;
    host.called("delete pam-ada-3").await;
    until("the bridge is gone", || {
        near.browser_count("pam-ada-3") == 0
    })
    .await;
    let far_hub = &far.server.state().hub;
    until("the tunnel ends", || !far_hub.has_worker_socket(&id)).await;
    until("the event arrives", || {
        far.registry
            .calls()
            .contains(&"delete pam-ada-3".to_owned())
    })
    .await;
}

/// A session that tells no output is watched by its screens.
#[tokio::test]
async fn the_screens_of_a_relayed_login_are_drawn_afar() {
    let (far, host) = relayed(|_| {}).await;
    let near = &host.server.server.state().hub;
    host.tell(login("open")).await;
    let _ = host.session("pam-ada-3").await;
    let shell = Notes::default();
    let worker = WorkerConn::new(shell.clone());
    let registered = near.register_worker("pam-ada-3", &worker, false).await;
    assert!(registered.is_ok());
    let (screen, _) = watch(&far).await;
    until("the bridge listens", || {
        near.browser_count("pam-ada-3") == 1
    })
    .await;
    for shown in ["one\ntwo", "three"] {
        let snapshot = object(json!({
            "type": "snapshot", "screen": shown, "cursor": {"x": 1, "y": 0},
            "cols": 80, "rows": 24, "screen_hash": "h", "cursor_at_end": false,
            "has_trailing_space": false, "prompt_detected": null, "ts": 1.0,
        }));
        assert!(near.broadcast("pam-ada-3", &snapshot).await.is_ok());
    }
    let drawn = "\x1b[H\x1b[2Jone\r\ntwo\x1b[1;2H\x1b[H\x1b[2Jthree\x1b[1;2H";
    until("the screens arrive", || screen.text() == drawn).await;
}

/// A relay that takes a tunnel, and reads from it when it is told to.
async fn slow_relay() -> (
    String,
    tokio::sync::watch::Sender<bool>,
    Arc<Mutex<Vec<u8>>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (go_on, reads) = tokio::sync::watch::channel(false);
    let read = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&read);
    let tunnel = json!({"ws_endpoint": format!("ws://{address}/tunnel/t"), "worker_token": "w"});
    let answer = tunnel.to_string();
    let answer = format!(
        "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{answer}",
        answer.len()
    );
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut first = [0; 4];
            while stream.peek(&mut first).await.unwrap() < first.len() {}
            if first == *b"POST" {
                let mut asked = [0; 4096];
                let _ = stream.read(&mut asked).await;
                let _ = stream.write_all(answer.as_bytes()).await;
                continue;
            }
            let (mut reads, kept) = (reads.clone(), Arc::clone(&kept));
            tokio::spawn(async move {
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                reads.wait_for(|reads| *reads).await.unwrap();
                while let Some(Ok(message)) = socket.next().await {
                    // The end of it is enough to know the last thing drawn.
                    *kept.lock().unwrap() = message.into_data().to_vec();
                }
            });
        }
    });
    (format!("http://{address}"), go_on, read)
}

/// It is behind an outbox of its own: the session goes on, and once the relay
/// reads again it is drawn the screen anew.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_reads_slowly_holds_nobody_up() {
    let (url, go_on, read) = slow_relay().await;
    let host = Host::start(|config| {
        config.pam.relay_url = Some(url);
        config.pam.relay_token = Some(Secret::new("t".to_owned()));
    })
    .await;
    let near = &host.server.server.state().hub;
    host.tell(login("open")).await;
    let _ = host.session("pam-ada-3").await;
    let shell = Notes::default();
    let worker = WorkerConn::new(shell.clone());
    let registered = near.register_worker("pam-ada-3", &worker, false).await;
    assert!(registered.is_ok());
    until("the bridge listens", || {
        near.browser_count("pam-ada-3") == 1
    })
    .await;
    let output = object(json!({"type": "term", "data": "x".repeat(100_000), "ts": 1.0}));
    let printed = async {
        for _ in 0..400 {
            assert!(near.broadcast("pam-ada-3", &output).await.is_ok());
        }
    };
    let printed = tokio::time::timeout(Duration::from_secs(20), printed).await;
    assert!(printed.is_ok(), "the session waits for the relay");
    assert_eq!(near.browser_count("pam-ada-3"), 1);

    go_on.send_replace(true);
    let screen = object(json!({"type": "snapshot", "screen": "as it is now"}));
    for _ in 0..200 {
        assert!(near.broadcast("pam-ada-3", &screen).await.is_ok());
        if read.lock().unwrap().ends_with(b"\x1b[H\x1b[2Jas it is now") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no new screen is drawn");
}

#[tokio::test]
async fn a_captured_login_can_only_be_watched_from_afar() {
    let (far, host) = relayed(|config| config.pam.mode = PamMode::Capture).await;
    let near = &host.server.server.state().hub;
    host.tell(capture(77, &host.path("uterm-cap-77.sock")))
        .await;
    host.called("create").await;
    let calls = host.server.registry.calls();
    let session = calls[0].strip_prefix("create ").unwrap();
    let shell = Notes::default();
    let worker = WorkerConn::new(shell.clone());
    assert!(near.register_worker(session, &worker, false).await.is_ok());
    let (screen, id) = watch(&far).await;
    until("the bridge listens", || near.browser_count(session) == 1).await;
    let typed = object(json!({"type": "input", "data": "rm"}));
    assert!(far.server.state().hub.send_worker(&id, &typed, None).await);
    let output = object(json!({"type": "term", "data": "seen", "ts": 1.0}));
    assert!(near.broadcast(session, &output).await.is_ok());
    until("the output arrives", || screen.text() == "seen").await;
    assert_eq!(shell.text(), "");
}

#[tokio::test]
async fn a_relay_that_fails_leaves_the_login_alone() {
    let failing = Router::new().fallback(|| async { StatusCode::OK });
    // A tunnel at an address nobody may be sent to.
    let astray = Router::new().fallback(|| async {
        json!({"ws_endpoint": "ws://169.254.169.254/tunnel/x", "worker_token": "t"}).to_string()
    });
    for url in [
        service(failing).await,
        service(astray).await,
        "https://169.254.169.254".to_owned(),
    ] {
        let host = Host::start(|config| {
            config.pam.relay_url = Some(url.clone());
            config.pam.relay_token = Some(Secret::new("t".to_owned()));
        })
        .await;
        host.tell(login("open")).await;
        let _ = host.session("pam-ada-3").await;
        host.tell(login("close")).await;
        host.called("delete pam-ada-3").await;
        let hub = &host.server.server.state().hub;
        assert_eq!(hub.browser_count("pam-ada-3"), 0);
    }
}

#[tokio::test]
async fn a_socket_that_cannot_be_made_stops_nothing_else() {
    for socket in ["relative.sock", "/nonexistent-uterm-dir/pam.sock"] {
        let mut config = config();
        config.pam.notify_socket = Some(socket.to_owned());
        let server = TestServer::start(config).await;
        let body = login("open");
        let reply = server
            .send("POST", EVENTS, &server.tokens.admin, Some(&body))
            .await;
        assert_eq!(reply.status, 200);
        within(server.stop()).await;
    }
}

#[tokio::test]
async fn events_come_in_over_http_too() {
    let server = TestServer::start(config()).await;
    let relay = token("relay", "operator", json!({}));
    let body = login("open");
    let answer = json!({"ok": true, "session_id": "pam-ada-3", "action": "created"});
    // The second changes nothing.
    for _ in 0..2 {
        let reply = server.send("POST", EVENTS, &relay, Some(&body)).await;
        assert_eq!((reply.status, reply.json()), (200, answer.clone()));
    }
    let made = server.registry.definition("pam-ada-3").await.unwrap();
    assert_eq!(made.connector_type, "shell");
    assert_eq!(made.owner.as_deref(), Some("ada"));
    assert_eq!(made.tags, ["pam", "notify", "ada"]);
    assert!(!made.auto_start && !made.ephemeral);
    for _ in 0..2 {
        let reply = server
            .send("POST", EVENTS, &relay, Some(&login("close")))
            .await;
        assert_eq!(reply.json()["action"], "deleted");
    }
    assert!(server.registry.definition("pam-ada-3").await.is_none());

    let bearer = format!("Bearer {relay}");
    let headers = [("Authorization", bearer.as_str())];
    for (body, status, answer) in [
        ("", 400, json!({"error": "invalid_json"})),
        ("[]", 400, json!({"error": "invalid_json"})),
        ("{}", 422, json!({"error": "unknown_event", "event": ""})),
        (
            r#"{"event":5}"#,
            422,
            json!({"error": "unknown_event", "event": "5"}),
        ),
        (
            r#"{"event":"open"}"#,
            422,
            json!({"error": "missing_username"}),
        ),
        (
            r#"{"event":"open","username":""}"#,
            422,
            json!({"error": "missing_username"}),
        ),
    ] {
        let reply = server.raw("POST", EVENTS, &headers, body).await;
        assert_eq!((reply.status, reply.json()), (status, answer), "{body}");
    }
    // A name that makes no session id.
    let body = json!({"event": "open", "username": "../x y"});
    let reply = server.send("POST", EVENTS, &relay, Some(&body)).await;
    assert_eq!(reply.status, 422, "{}", reply.body);
}

#[tokio::test]
async fn only_operators_report_logins() {
    let server = TestServer::start(config()).await;
    let body = login("open");
    let reader = token("oper1", "operator", json!({"scope": "session.read"}));
    for (caller, status) in [
        ("", 401),
        (server_support::WORKER_TOKEN, 401),
        (server.tokens.viewer.as_str(), 403),
        (reader.as_str(), 403),
        (server.tokens.operator.as_str(), 200),
        (server.tokens.admin.as_str(), 200),
    ] {
        let reply = server.send("POST", EVENTS, caller, Some(&body)).await;
        assert_eq!(reply.status, status, "{caller}");
    }
}
