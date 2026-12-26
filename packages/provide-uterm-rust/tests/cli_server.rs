// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm server`: Go `cli/server_test.go`, `server_more_test.go`,
//! `server_wiring_test.go`, `server_build_failures_test.go` and
//! `livedriver_test.go`.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

mod hosted_kit;

use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use hosted_kit::{until, Home, NO_SESSIONS, ONE_SHELL, WAIT};
use provide_uterm::cli::{run, wait_ready, Console, HostedOptions, HostedServer};
use provide_uterm::controlchannel::Chunk;
use provide_uterm::controlplane::{bootstrap, Backend, Config, ResumeTokenRecord};
use provide_uterm::server::{encode_message, FrameReader, SessionRegistry as _};
use serde_json::{json, Map, Value};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

type Browser = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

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

/// The status and the JSON of `path` at the server at `url`.
async fn get(url: &str, path: &str) -> (u16, Value) {
    hosted_kit::call(url, "GET", path, "", None).await
}

/// As a process of its own: only so can the token's place be set.
#[cfg(unix)]
#[tokio::test]
async fn the_command_serves_until_it_is_told_to_stop() {
    use std::process::Stdio;

    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};

    let home = Home::new();
    let config = home.config(&format!("[auth]\nmode = \"dev_token\"\n{NO_SESSIONS}"));
    let token = home.path().join("token");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_uterm"))
        .args(["server", "--port", "0", "--config"])
        .arg(&config)
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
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

/// Every client finds a server there that is told its name, and one that is told
/// 127.0.0.1.
#[tokio::test]
async fn a_name_to_listen_on_is_its_ipv4_address() {
    let home = Home::new();
    let options = HostedOptions {
        host: Some("localhost".to_owned()),
        ..home.options()
    };
    let started = HostedServer::start(home.load(NO_SESSIONS), options).await;
    let url = started.expect("started").base_url();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
}

/// The routes are the server's; what they work with is brought here.
#[tokio::test]
async fn a_server_can_deliver_to_webhooks() {
    let home = Home::new();
    let server = home.serve(NO_SESSIONS).await;
    let (status, body) = server
        .call("GET", "/api/sessions/idle/webhooks", None)
        .await;
    assert_eq!(status, 200, "{body}");
    server.stop().await;
}

#[tokio::test]
async fn expired_rows_of_the_control_plane_go() {
    let home = Home::new();
    let database = home.path().join("plane.sqlite").display().to_string();
    let plane = format!(
        "[control_plane]\nbackend = \"sqlite\"\ndatabase_url = \"{database}\"\n\
         reap_interval_s = 1\nreap_retention_s = 0\n{NO_SESSIONS}"
    );
    let engine = bootstrap::new(Config {
        backend: Backend::Sqlite,
        database_url: database,
        ..Config::default()
    });
    engine.open().expect("opened");
    engine.migrate().expect("migrated");
    let mut change = engine.begin().expect("begun");
    let row = ResumeTokenRecord {
        token_value: "old".to_owned(),
        session_id: "s".to_owned(),
        role: "viewer".to_owned(),
        created_at: 1.0,
        expires_at: 2.0,
        was_hijack_owner: false,
        revoked_at: None,
        holder: None,
    };
    let created = change.token_store().create_resume_token(&row);
    created.expect("created");
    change.commit().expect("committed");

    let server = home.serve(&plane).await;
    until("the row is gone", || async {
        let mut read = engine.begin().expect("begun");
        let found = read.token_store().get_resume_token("old").expect("read");
        read.rollback().expect("ended");
        found.is_none()
    })
    .await;
    server.stop().await;
    engine.close().expect("closed");
}

/// What comes after the database is opened may fail as well.
#[tokio::test]
async fn a_start_that_fails_leaves_no_database_open() {
    let home = Home::new();
    let dir = home.path().display();
    let database = home.path().join("plane.sqlite");
    std::fs::write(home.path().join("file"), "").expect("written");
    let plane =
        format!("[control_plane]\nbackend = \"sqlite\"\ndatabase_url = \"{dir}/plane.sqlite\"\n");
    for (more, reason) in [
        (
            "[[graphical_targets]]\ntarget_id = \"g\"\nprotocol = \"rfb\"\n".to_owned(),
            "address",
        ),
        (
            format!(
                "[session_persistence]\npersist_capture = true\nstate_dir = \"{dir}/file/x\"\n"
            ),
            "",
        ),
    ] {
        let started = HostedServer::start(home.load(&format!("{plane}{more}")), home.options());
        let error = tokio::time::timeout(WAIT, started).await.expect("in time");
        let error = error.expect_err("refused").to_string();
        assert!(!error.is_empty() && error.contains(reason), "{error}");
        assert!(database.exists());
        // The last connection that is closed takes it along.
        assert!(!database.with_extension("sqlite-wal").exists());
    }
}

/// The next frame of `kind` that the browser is sent.
async fn told(browser: &mut Browser, kind: &str) -> Value {
    let mut reader = FrameReader::new(1 << 20);
    let wait = async {
        loop {
            let message = browser.next().await.expect("open").expect("a message");
            let Message::Text(text) = message else {
                continue;
            };
            for chunk in reader.read(&text).expect("a frame") {
                if let Chunk::Control(frame) = chunk {
                    if frame["type"] == kind {
                        return Value::Object(frame);
                    }
                }
            }
        }
    };
    tokio::time::timeout(WAIT, wait).await.expect("told")
}

/// As `/api/durability/capabilities` promises for a database.
#[tokio::test]
async fn a_browser_resumes_after_a_restart() {
    let home = Home::new();
    let path = "/ws/browser/idle/term";
    let plane = format!(
        "[control_plane]\nbackend = \"sqlite\"\ndatabase_url = \"{}/plane.sqlite\"\n{NO_SESSIONS}",
        home.path().display()
    );
    let server = home.serve(&plane).await;
    let (_, durable) = server
        .call("GET", "/api/durability/capabilities", None)
        .await;
    assert_eq!(durable["durable_state"], json!(["resume_tokens"]));
    let mut browser = server.websocket(path, &server.token).await;
    let token = told(&mut browser, "hello").await["resume_token"].clone();
    drop(browser);
    server.stop().await;

    let server = home.serve(&plane).await;
    let mut browser = server.websocket(path, &server.token).await;
    told(&mut browser, "hello").await;
    let ask = [("type", json!("resume")), ("token", token)];
    let ask = Map::from_iter(ask.map(|(name, value)| (name.to_owned(), value)));
    let ask = Message::Text(encode_message(&ask).into());
    browser.send(ask).await.expect("sent");
    let hello = told(&mut browser, "hello").await;
    assert_eq!(hello["resumed"], true, "{hello}");
    drop(browser);
    server.stop().await;
}
