// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server `uterm server` runs, in this process, keeping to a directory of
//! its own.

// Reason: each test binary uses its own part of this module, and a test
// asserts by panicking.
#![allow(dead_code, unreachable_pub, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use provide_uterm::cli::{CliError, HostedOptions, HostedServer, HostedSessions};
use provide_uterm::serverconfig::{load_server_config, LoadOptions, UtermServerConfig};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::WebSocketStream;
use tokio_util::sync::CancellationToken;

/// Longest any one step may take.
pub const WAIT: Duration = Duration::from_secs(20);

pub const ONE_SHELL: &str = "[[sessions]]\nsession_id = \"main\"\nconnector_type = \"shell\"\n";
pub const NO_SESSIONS: &str = "[[sessions]]\nsession_id = \"idle\"\nauto_start = false\n";

/// `future`, which must not take longer than [`WAIT`].
pub async fn within<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(WAIT, future).await.expect("in time")
}

/// A directory for everything a server writes, and its configuration.
pub struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("a directory");
        Self { dir }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Writes a configuration that keeps to this directory, with `more`.
    pub fn config(&self, more: &str) -> PathBuf {
        let dir = self.path().display();
        let text = format!(
            "[server]\nhost = \"127.0.0.1\"\n[recording]\ndirectory = \"{dir}/recordings\"\n\
             [profiles]\ndirectory = \"{dir}/profiles\"\n{more}"
        );
        let path = self.path().join("server.toml");
        std::fs::write(&path, text).expect("written");
        path
    }

    pub fn load(&self, more: &str) -> UtermServerConfig {
        load_server_config(Some(&self.config(more)), &LoadOptions::default()).expect("a config")
    }

    pub fn options(&self) -> HostedOptions {
        HostedOptions {
            port: Some(0),
            auth_mode: Some("dev_token".to_owned()),
            dev_token_path: Some(self.path().join("token")),
            ..HostedOptions::default()
        }
    }

    /// A server with `more` in its configuration, serving.
    pub async fn serve(&self, more: &str) -> Hosted {
        self.serve_config(self.load(more)).await
    }

    pub async fn serve_config(&self, config: UtermServerConfig) -> Hosted {
        let server = HostedServer::start(config, self.options()).await;
        let server = server.expect("started");
        let stop = CancellationToken::new();
        Hosted {
            url: server.base_url(),
            token: server.token().expect("a token").expose().to_owned(),
            sessions: server.sessions().clone(),
            serving: tokio::spawn(server.serve(stop.clone().cancelled_owned())),
            stop,
        }
    }
}

/// A server that serves until it is stopped.
pub struct Hosted {
    pub url: String,
    /// The development token, an admin's.
    pub token: String,
    pub sessions: HostedSessions,
    stop: CancellationToken,
    serving: JoinHandle<Result<(), CliError>>,
}

impl Hosted {
    pub async fn stop(self) {
        self.stop.cancel();
        let served = within(self.serving).await;
        served.expect("no panic").expect("closed cleanly");
    }

    /// The status and the JSON the server answers its admin with.
    pub async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        call(&self.url, method, path, &self.token, body).await
    }

    /// Opens a WebSocket as whoever holds `token`.
    pub async fn websocket(&self, path: &str, token: &str) -> WebSocketStream<TcpStream> {
        websocket(&self.url, path, token).await.expect("upgraded")
    }
}

/// Opens a WebSocket to the server at `url`, if it lets the caller.
pub async fn websocket(url: &str, path: &str, token: &str) -> Option<WebSocketStream<TcpStream>> {
    let address = url.strip_prefix("http://").expect("http");
    let request = format!("ws://{address}{path}").into_client_request();
    let mut request = request.expect("a request");
    let bearer = format!("Bearer {token}").parse().expect("a header");
    request.headers_mut().insert("authorization", bearer);
    let stream = TcpStream::connect(address).await.expect("connected");
    let opened = within(tokio_tungstenite::client_async(request, stream)).await;
    opened.ok().map(|(socket, _)| socket)
}

/// The status and the JSON the server at `url` answers with.
pub async fn call(
    url: &str,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let bearer = format!("Bearer {token}");
    let headers = [("authorization", bearer.as_str())];
    let (status, _, body) = ask(url, method, path, &headers, body).await;
    (status, serde_json::from_str(&body).unwrap_or_default())
}

/// The status, the head and the body the server at `url` answers with.
pub async fn ask(
    url: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (u16, String, String) {
    let body = body.map(|body| body.to_string()).unwrap_or_default();
    ask_text(url, method, path, headers, &body).await
}

/// The same for a body that need not be JSON.
pub async fn ask_text(
    url: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    let address = url.strip_prefix("http://").expect("http");
    let mut stream = TcpStream::connect(address).await.expect("connected");
    let headers: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: {address}\r\n{}\
         content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        headers.concat(),
        body.len()
    );
    stream.write_all(request.as_bytes()).await.expect("sent");
    let mut answer = String::new();
    let read = within(stream.read_to_string(&mut answer)).await;
    read.expect("an answer");
    let (head, body) = answer.split_once("\r\n\r\n").expect("a head");
    let status = head.split(' ').nth(1).expect("a status");
    let status = status.parse().expect("a number");
    (status, head.to_owned(), body.to_owned())
}

/// Waits until `ready` says so.
pub async fn until<F: std::future::Future<Output = bool>>(
    what: &str,
    mut ready: impl FnMut() -> F,
) {
    let wait = async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let done = tokio::time::timeout(WAIT, wait).await;
    assert!(done.is_ok(), "never: {what}");
}
