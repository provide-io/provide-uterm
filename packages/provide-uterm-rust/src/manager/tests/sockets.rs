// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::WebSocketStream;

use super::*;
use crate::manager::{run_until, serve, RunError};

type Client = WebSocketStream<TcpStream>;

async fn within<F: std::future::Future>(future: F) -> F::Output {
    let ended = tokio::time::timeout(Duration::from_secs(20), future).await;
    ended.expect("in time")
}

async fn connect(
    address: SocketAddr,
    path: &str,
    host: &str,
    origin: Option<&str>,
) -> Result<Client, Error> {
    let mut request = format!("ws://{address}{path}").into_client_request()?;
    let headers = request.headers_mut();
    headers.insert("host", host.parse().unwrap());
    if let Some(origin) = origin {
        headers.insert("origin", origin.parse().unwrap());
    }
    let stream = TcpStream::connect(address).await?;
    let opening = tokio_tungstenite::client_async(request, stream);
    within(opening).await.map(|(client, _)| client)
}

/// What the server closes a socket with, after whatever it says before.
async fn close_code(client: &mut Client) -> u16 {
    loop {
        match within(client.next()).await {
            Some(Ok(Message::Close(frame))) => return frame.unwrap().code.into(),
            Some(Ok(_)) => {}
            other => panic!("expected a close, got {other:?}"),
        }
    }
}

/// How a request for a WebSocket went.
pub(super) enum Opened {
    /// Refused before it was one, with a status.
    Refused(u16),
    /// Closed right after, with a code.
    Closed(u16),
    Open,
}

/// Opens a WebSocket on `router`.
pub(super) async fn open(router: Router, path: &str, host: &str, origin: Option<&str>) -> Opened {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(serve(listener, router, async move {
        let _ = stopped.await;
    }));
    let opened = match connect(address, path, host, origin).await {
        Err(Error::Http(response)) => Opened::Refused(response.status().as_u16()),
        Err(error) => panic!("{error}"),
        Ok(mut client) => {
            // One that stays open answers, and a refused one is closed first.
            client.send(Message::Ping("here".into())).await.unwrap();
            match within(client.next()).await {
                Some(Ok(Message::Pong(_))) => Opened::Open,
                Some(Ok(Message::Close(frame))) => Opened::Closed(frame.unwrap().code.into()),
                other => panic!("{other:?}"),
            }
        }
    };
    drop(stop);
    within(serving).await.unwrap();
    opened
}

/// A tool or a page whose computer sleeps does not count for ever.
#[tokio::test]
async fn whoever_does_not_answer_is_let_go() {
    for path in ["/ws/mcp-client", "/ws/swarm"] {
        let mut serving = Serving::start(|_| ()).await;
        let mut client = serving.connect(path).await;
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(41)).await;
        tokio::time::resume();
        let code = loop {
            match within(client.next()).await.unwrap().unwrap() {
                Message::Close(frame) => break u16::from(frame.unwrap().code),
                message => assert!(message.is_ping() || message.is_text(), "{message:?}"),
            }
        };
        assert_eq!(code, 1011, "{path}");
        drop(serving.stop.take());
        within(serving.server).await.unwrap().unwrap();
    }
}

/// A manager that serves on a port of its own.
struct Serving {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    server: JoinHandle<Result<(), RunError>>,
    _dir: TempDir,
}

impl Serving {
    async fn start(adjust: impl FnOnce(&mut ManagerConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ManagerConfig {
            port: 0,
            ..config_in(dir.path())
        };
        adjust(&mut config);
        let options = ManagerOptions {
            environment: environment(&[]),
            ..ManagerOptions::default()
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let (ready, address) = oneshot::channel();
        let server = tokio::spawn(run_until(
            config,
            options,
            async move {
                let _ = stopped.await;
            },
            move |address| ready.send(address).unwrap(),
        ));
        Self {
            address: within(address).await.unwrap(),
            stop: Some(stop),
            server,
            _dir: dir,
        }
    }

    async fn connect(&self, path: &str) -> Client {
        connect(self.address, path, "localhost", None)
            .await
            .unwrap()
    }

    /// Reports an agent, so that the status changes.
    async fn report(&self, body: &str) {
        let request = format!(
            "POST /agent/a/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let answer = super::exchange(self.address, &request).await;
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    }
}

#[tokio::test]
async fn whoever_watches_is_sent_the_status_whenever_it_changes() {
    let mut serving = Serving::start(|_| ()).await;
    let mut watcher = serving.connect("/ws/swarm").await;
    // Not listened to.
    watcher.send(Message::text("hello")).await.unwrap();
    watcher.send(Message::Ping("x".into())).await.unwrap();
    let heard = within(watcher.next()).await.unwrap().unwrap();
    assert!(heard.is_pong(), "nothing has changed: {heard:?}");
    for state in ["running", "completed"] {
        serving.report(&format!(r#"{{"state": "{state}"}}"#)).await;
        let status = within(watcher.next()).await.unwrap().unwrap();
        let status: Value = serde_json::from_str(status.to_text().unwrap()).unwrap();
        assert_eq!(status["agents"][0]["state"], state);
    }
    drop(serving.stop.take());
    assert_eq!(close_code(&mut watcher).await, 1012);
    drop(watcher);
    within(serving.server).await.unwrap().unwrap();
}

/// The last tool has gone, and no agent is at work.
#[tokio::test]
async fn a_manager_that_nobody_needs_ends_if_it_is_to() {
    let serving = Serving::start(|config| {
        config.auto_shutdown_enabled = true;
        config.auto_shutdown_grace_s = 0.3;
    })
    .await;
    // One that comes back in time keeps it.
    let first = serving.connect("/ws/mcp-client").await;
    drop(first);
    let mut second = serving.connect("/ws/mcp-client").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!serving.server.is_finished());
    // So does an agent at work.
    serving.report(r#"{"state": "running"}"#).await;
    second.close(None).await.unwrap();
    drop(second);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!serving.server.is_finished());
    serving.report(r#"{"state": "completed"}"#).await;
    drop(serving.connect("/ws/mcp-client").await);
    within(serving.server).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_manager_goes_on_without_tools_unless_it_is_to_end() {
    let serving = Serving::start(|config| config.auto_shutdown_grace_s = 0.0).await;
    drop(serving.connect("/ws/mcp-client").await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!serving.server.is_finished());
    let mut tool = serving.connect("/ws/mcp-client").await;
    drop(serving.stop);
    assert_eq!(close_code(&mut tool).await, 1012);
    drop(tool);
    within(serving.server).await.unwrap().unwrap();
}
