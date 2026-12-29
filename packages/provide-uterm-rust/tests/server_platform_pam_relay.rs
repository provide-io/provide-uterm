// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! PAM logins that are shown on another server, and used from there. Ports
//! `server_pam_tunnel_test.go`.

#![cfg(test)]
#![cfg(unix)]

mod pam_kit;
mod server_support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use futures_util::StreamExt as _;
use pam_kit::{capture, login, service, until, Host};
use provide_uterm::controlchannel::Chunk;
use provide_uterm::hub::{BrowserConn, BrowserSocket, Role, SocketError, WorkerConn, WorkerSocket};
use provide_uterm::server::FrameReader;
use provide_uterm::serverconfig::{EgressProxy, PamMode, Secret, UtermServerConfig};
use serde_json::json;
use server_support::{config, object, token, TestServer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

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
