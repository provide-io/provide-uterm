// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm server`: Go `cli/server_test.go`, `server_more_test.go`,
//! `server_wiring_test.go`, `server_build_failures_test.go` and
//! `livedriver_test.go`.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use provide_uterm::cli::{run, wait_ready, Console, HostedOptions, HostedServer};
use provide_uterm::server::SessionRegistry as _;
use provide_uterm::serverconfig::{load_server_config, LoadOptions, UtermServerConfig};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

/// Longest any one step may take.
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Output {
    fn text(&self) -> String {
        let bytes = self.0.lock().expect("not poisoned").clone();
        String::from_utf8(bytes).expect("UTF-8")
    }
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A directory for everything a server writes, and its configuration.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a directory");
        Self { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Writes a configuration that keeps to this directory, with `more`.
    fn config(&self, more: &str) -> PathBuf {
        let dir = self.path().display();
        let text = format!(
            "[server]\nhost = \"127.0.0.1\"\n[recording]\ndirectory = \"{dir}/recordings\"\n\
             [profiles]\ndirectory = \"{dir}/profiles\"\n{more}"
        );
        let path = self.path().join("server.toml");
        std::fs::write(&path, text).expect("written");
        path
    }

    fn load(&self, more: &str) -> UtermServerConfig {
        load_server_config(Some(&self.config(more)), &LoadOptions::default()).expect("a config")
    }

    fn options(&self) -> HostedOptions {
        HostedOptions {
            port: Some(0),
            auth_mode: Some("dev_token".to_owned()),
            dev_token_path: Some(self.path().join("token")),
            ..HostedOptions::default()
        }
    }
}

const ONE_SHELL: &str = "[[sessions]]\nsession_id = \"main\"\nconnector_type = \"shell\"\n";
const NO_SESSIONS: &str = "[[sessions]]\nsession_id = \"idle\"\nauto_start = false\n";

/// The status and the JSON of `path` at the server at `url`.
async fn get(url: &str, path: &str) -> (u16, Value) {
    get_as(url, path, "").await
}

/// The same, presenting `token`.
async fn get_as(url: &str, path: &str, token: &str) -> (u16, Value) {
    let address = url.strip_prefix("http://").expect("http");
    let mut stream = TcpStream::connect(address).await.expect("connected");
    let request = format!(
        "GET {path} HTTP/1.1\r\nhost: {address}\r\nauthorization: Bearer {token}\r\n\
         connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.expect("sent");
    let mut answer = String::new();
    let read = stream.read_to_string(&mut answer);
    let read = tokio::time::timeout(WAIT, read).await.expect("in time");
    read.expect("an answer");
    let (head, body) = answer.split_once("\r\n\r\n").expect("a head");
    let status = head.split(' ').nth(1).expect("a status");
    let body = serde_json::from_str(body).unwrap_or_default();
    (status.parse().expect("a number"), body)
}

/// As a process of its own: only so can the token's place be set.
#[cfg(unix)]
#[tokio::test]
async fn the_command_serves_until_it_is_told_to_stop() {
    use tokio::io::{AsyncBufReadExt as _, BufReader};

    let home = Home::new();
    let config = home.config(&format!("[auth]\nmode = \"dev_token\"\n{NO_SESSIONS}"));
    let token = home.path().join("token");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_uterm"))
        .args(["server", "--port", "0", "--config"])
        .arg(&config)
        .env("UTERM_DEV_TOKEN_PATH", &token)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawned");
    let mut errors = BufReader::new(child.stderr.take().expect("piped"));
    let mut said = String::new();
    let url = tokio::time::timeout(WAIT, async {
        loop {
            let begun = said.len();
            let read = errors.read_line(&mut said).await.expect("a line");
            assert_ne!(read, 0, "ended: {said}");
            let line = said.get(begun..).unwrap_or_default().trim_end();
            if let Some(url) = line.strip_prefix("uterm server listening on ") {
                break url.to_owned();
            }
        }
    })
    .await
    .expect("announced");
    assert!(!url.ends_with(":0"), "{url}");
    let (status, health) = get(&url, "/api/health").await;
    assert_eq!((status, &health["ok"]), (200, &Value::Bool(true)));

    let id = child.id().expect("running").to_string();
    let told = std::process::Command::new("kill")
        .args(["-TERM", &id])
        .status();
    assert!(told.expect("kill").success());
    let status = tokio::time::timeout(WAIT, child.wait()).await;
    assert_eq!(status.expect("in time").expect("waited").code(), Some(0));
    errors.read_to_string(&mut said).await.expect("the rest");
    let mut out = String::new();
    let mut output = child.stdout.take().expect("piped");
    output.read_to_string(&mut out).await.expect("output");
    assert_eq!(out, "", "output is for what was asked for");
    let place = format!("development token in {}", token.display());
    assert!(said.contains(&place), "{said}");
    let secret = std::fs::read_to_string(&token).expect("a token");
    assert!(
        !said.contains(secret.trim()),
        "the token itself was printed"
    );
}

#[tokio::test]
async fn a_server_that_cannot_start_says_why() {
    let home = Home::new();
    let missing = home.path().join("none.toml").display().to_string();
    let console = |err: &Output| Console::new(Output::default(), err.clone());
    let err = Output::default();
    let args = ["uterm", "server", "--config", &missing];
    let code = run(args, &console(&err), &CancellationToken::new()).await;
    assert_eq!(code, 1, "{}", err.text());

    let taken = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bound");
    let port = taken.local_addr().expect("an address").port().to_string();
    let config = home.config("").display().to_string();
    let err = Output::default();
    let args = ["uterm", "server", "--config", &config, "--port", &port];
    let code = run(args, &console(&err), &CancellationToken::new()).await;
    assert_eq!(code, 1);
    let said = err.text();
    assert!(
        said.contains(&format!("cannot listen on 127.0.0.1:{port}")),
        "{said}"
    );
}

#[tokio::test]
async fn what_cannot_be_opened_or_is_not_there_stops_the_start() {
    let home = Home::new();
    let dir = home.path().display();
    let file = home.path().join("file");
    std::fs::write(&file, "").expect("written");
    let below = file.join("db.sqlite");
    for (more, reason) in [
        (
            format!(
                "[control_plane]\nbackend = \"sqlite\"\ndatabase_url = \"{}\"\n",
                below.display()
            ),
            "",
        ),
        (
            format!(
                "[session_persistence]\npersist_capture = true\nstate_dir = \"{dir}/file/x\"\n"
            ),
            "",
        ),
        (
            "[[graphical_targets]]\ntarget_id = \"g\"\nprotocol = \"rfb\"\n".to_owned(),
            "address",
        ),
    ] {
        let started = HostedServer::start(home.load(&more), home.options()).await;
        let error = started.expect_err("refused").to_string();
        assert!(!error.is_empty() && error.contains(reason), "{error}");
    }
}

#[tokio::test]
async fn a_server_brings_its_sessions_up_and_takes_them_down() {
    let home = Home::new();
    let sqlite = format!(
        "[control_plane]\nbackend = \"sqlite\"\ndatabase_url = \"{}/plane.sqlite\"\n{ONE_SHELL}",
        home.path().display()
    );
    let server = HostedServer::start(home.load(&sqlite), home.options())
        .await
        .expect("started");
    assert_eq!(server.auth_mode(), "jwt", "which dev_token turns into");
    assert!(server.token().is_some());
    let url = server.base_url();
    let sessions = server.sessions().clone();
    let stop = CancellationToken::new();
    let stopped = stop.clone().cancelled_owned();
    let serving = tokio::spawn(server.serve(stopped));
    let (status, _) = get(&url, "/api/health").await;
    assert_eq!(status, 200);
    tokio::time::timeout(WAIT, async {
        while !sessions.status("main").await.expect("there").connected {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("up");
    stop.cancel();
    let served = tokio::time::timeout(WAIT, serving).await.expect("in time");
    served.expect("no panic").expect("closed cleanly");
    let status = sessions.status("main").await.expect("there");
    assert!(!status.connected);
    assert!(home.path().join("plane.sqlite").exists());
}

#[tokio::test]
async fn a_server_with_nothing_to_wait_for_is_ready() {
    let home = Home::new();
    let server = HostedServer::start(home.load(NO_SESSIONS), home.options())
        .await
        .expect("started");
    let ready = wait_ready(server.sessions());
    tokio::time::timeout(WAIT, ready).await.expect("ready");
}

/// The routes are the server's; what they work with is brought here.
#[tokio::test]
async fn a_server_can_deliver_to_webhooks() {
    let home = Home::new();
    let server = HostedServer::start(home.load(NO_SESSIONS), home.options())
        .await
        .expect("started");
    let url = server.base_url();
    let token = server.token().expect("a token").expose().to_owned();
    let stop = CancellationToken::new();
    let serving = tokio::spawn(server.serve(stop.clone().cancelled_owned()));
    let (status, body) = get_as(&url, "/api/sessions/idle/webhooks", &token).await;
    assert_eq!(status, 200, "{body}");
    stop.cancel();
    serving.await.expect("no panic").expect("closed cleanly");
}
