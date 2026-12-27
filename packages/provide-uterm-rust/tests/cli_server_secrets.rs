// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! No credential reaches what `uterm server` writes to its terminal or its
//! log, at the most talkative level, whether it is taken, refused, or the
//! service it is for fails.

// The process is told to stop by a signal.
#![cfg(unix)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

mod hosted_kit;

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use hosted_kit::{ask, call, until, websocket, within, Home, NO_SESSIONS, WAIT};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpStream, UnixStream};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// What every credential made up here has in it.
const MARK: &str = "hunter2";

/// A credential of its own for `what`.
fn secret(what: &str) -> String {
    format!("{MARK}-{what}-0123456789abcdef0123456789abcdef")
}

/// A service that fails whatever it is asked. Its address.
async fn broken_service() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
    let listener = listener.expect("bound");
    let address = listener.local_addr().expect("an address");
    let router = axum::Router::new().fallback(|| async { StatusCode::INTERNAL_SERVER_ERROR });
    tokio::spawn(async move { axum::serve(listener, router).await });
    address.to_string()
}

/// `uterm server` as a process, and all it has written.
struct Process {
    child: Child,
    url: String,
    said: Arc<Mutex<String>>,
    readers: Vec<JoinHandle<()>>,
}

fn read(
    from: impl AsyncRead + Unpin + Send + 'static,
    said: &Arc<Mutex<String>>,
) -> JoinHandle<()> {
    let said = Arc::clone(said);
    tokio::spawn(async move {
        let mut lines = BufReader::new(from).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut said = said.lock().expect("not poisoned");
            said.push_str(&line);
            said.push('\n');
        }
    })
}

/// The command that runs a server which keeps to `home`.
fn uterm_server(home: &Home, config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uterm"));
    command
        .args(["server", "--port", "0", "--config"])
        .arg(config)
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("XDG_CACHE_HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env("UTERM_DEV_TOKEN_PATH", home.path().join("token"))
        .env("PROVIDE_LOG_LEVEL", "TRACE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

impl Process {
    /// With `recording` in the section that [`Home`] writes, and `config` after it.
    async fn start(home: &Home, recording: &str, config: &str) -> Self {
        let path = home.config(config);
        let text = std::fs::read_to_string(&path).expect("read");
        let text = text.replacen("[recording]\n", &format!("[recording]\n{recording}\n"), 1);
        std::fs::write(&path, text).expect("written");
        Self::watch(uterm_server(home, &path)).await
    }

    async fn watch(mut command: Command) -> Self {
        let mut child = command.spawn().expect("spawned");
        let said = Arc::new(Mutex::new(String::new()));
        let readers = vec![
            read(child.stdout.take().expect("piped"), &said),
            read(child.stderr.take().expect("piped"), &said),
        ];
        let url = Mutex::new(String::new());
        until("the server listens", || async {
            let said = said.lock().expect("not poisoned");
            let found = said
                .lines()
                .find_map(|line| line.strip_prefix("uterm server listening on "));
            let listens = found.is_some();
            let mut url = url.lock().expect("not poisoned");
            found.unwrap_or_default().clone_into(&mut url);
            listens
        })
        .await;
        Self {
            child,
            url: url.into_inner().expect("not poisoned"),
            said,
            readers,
        }
    }

    /// Waits until `what` was written.
    async fn says(&self, what: &str) {
        let written = || self.said.lock().expect("not poisoned").clone();
        let deadline = tokio::time::Instant::now() + WAIT;
        while !written().contains(what) {
            let late = tokio::time::Instant::now() > deadline;
            assert!(!late, "no {what} in:\n{}", written());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Stops the server and returns all it wrote.
    async fn stop(mut self) -> String {
        let id = self.child.id().expect("running").to_string();
        let told = std::process::Command::new("kill")
            .args(["-TERM", &id])
            .status();
        assert!(told.expect("kill").success());
        within(self.child.wait()).await.expect("waited");
        for reader in self.readers {
            within(reader).await.expect("read");
        }
        let said = self.said.lock().expect("not poisoned");
        said.clone()
    }
}

type Socket = WebSocketStream<TcpStream>;

/// None of `secrets`, and nothing with [`MARK`] in it, was written.
fn assert_kept(said: &str, secrets: &[(&str, String)]) {
    for line in said.lines() {
        assert!(!line.contains(MARK), "a marked credential: {line}");
        for (what, secret) in secrets {
            assert!(secret.len() > 12, "{what} is no secret: {secret:?}");
            assert!(!line.contains(secret.as_str()), "the {what}: {line}");
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    let found = value[key].as_str();
    found.expect("it is in the answer").to_owned()
}

/// Asks for a session page and for the API with `credential` wherever a
/// credential can be.
async fn present(url: &str, session: &str, credential: &str) {
    let bearer = format!("Bearer {credential}");
    let cookies = format!("uterm_token={credential}; uterm_tunnel_{session}={credential}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("x-api-key", credential),
        ("cookie", cookies.as_str()),
        ("x-uterm-signature", credential),
    ];
    for header in headers {
        for path in [
            format!("/api/sessions/{session}"),
            format!("/app/session/{session}?token={credential}&access_token={credential}"),
            format!("/worker/{session}/hijack/acquire"),
        ] {
            ask(url, "GET", &path, &[header], None).await;
        }
    }
    for path in [
        format!("/ws/browser/{session}/term"),
        format!("/ws/worker/{session}/term"),
        format!("/tunnel/{session}"),
    ] {
        drop(websocket(url, &format!("{path}?token={credential}"), credential).await);
    }
}

/// The resume token the server gives the browser of `session`, which then uses
/// `resume` and types a password.
async fn browse(server: &Process, session: &str, token: &str, resume: &str) -> (Socket, String) {
    let path = format!("/ws/browser/{session}/term");
    let socket = websocket(&server.url, &path, token).await;
    let mut socket = socket.expect("upgraded");
    let hello = within(async {
        loop {
            let message = socket.next().await.expect("open").expect("a message");
            let message = message.into_text().expect("text").to_string();
            if let Some((_, rest)) = message.split_once("\"resume_token\":\"") {
                break rest.split('"').next().unwrap_or_default().to_owned();
            }
        }
    })
    .await;
    for frame in [
        json!({"type": "resume", "token": resume}),
        json!({"type": "input", "data": format!("{}\r", secret("typed"))}),
    ] {
        let frame = frame.as_object().expect("an object").clone();
        let frame = provide_uterm::server::encode_message(&frame);
        socket.send(Message::text(frame)).await.expect("sent");
    }
    server.says("policy_webhook_failed").await;
    (socket, hello)
}

/// A proxy that has no answer for anybody, and whom it was asked for.
async fn egress_proxy() -> (String, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let noted = Arc::clone(&asked);
    let answer = move |request: axum::extract::Request| async move {
        let given = request.headers().get("proxy-authorization").cloned();
        let given = given.is_some_and(|value| value.as_bytes().starts_with(b"Basic "));
        let line = format!("{} {given}", request.uri());
        noted.lock().expect("not poisoned").push(line);
        StatusCode::BAD_GATEWAY
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
    let listener = listener.expect("bound");
    let address = listener.local_addr().expect("an address");
    let router = axum::Router::new().fallback(answer);
    tokio::spawn(async move { axum::serve(listener, router).await });
    (address.to_string(), asked)
}

/// All webhooks of one server leave through the proxy it was told of, whatever
/// the environment says. Their names have no address here.
#[tokio::test]
async fn every_webhook_leaves_through_the_proxy() {
    let home = Home::new();
    let (proxy, asked) = egress_proxy().await;
    let (hostile, astray) = egress_proxy().await;
    let recording = "enabled_by_default = true\nstore_type = \"webhook\"\nflush_batch_size = 1\n\
         webhook_url = \"https://recording.invalid/\"";
    let config = format!(
        "[security]\negress_proxy_url = \"http://u:{}@{proxy}\"\n\
         [auth]\nmode = \"dev_token\"\n\
         [pam]\nnotify_socket = \"{}/pam.sock\"\nrelay_url = \"https://relay.invalid\"\n\
         relay_token = \"{}\"\nmode = \"capture\"\nrequire_peer_uids = [{}]\n\
         capture_owner = \"hook\"\ncapture_owner_hook_url = \"https://owner.invalid/\"\n\
         capture_owner_hook_secret = \"{}\"\n\
         [governance]\nbehavioral_fail_open = true\nbehavioral_audit_interval_s = 0.2\n\
         policy_webhook_url = \"https://policy.invalid/\"\n\
         behavioral_audit_url = \"https://audit.invalid/\"\n\
         telemetry_webhook_url = \"https://telemetry.invalid/\"\n\
         registry_webhook_url = \"https://registry.invalid/\"\n\
         [[sessions]]\nsession_id = \"main\"\nconnector_type = \"shell\"\ninput_mode = \"open\"\n",
        secret("egress"),
        home.path().display(),
        secret("relay"),
        rustix::process::geteuid().as_raw(),
        secret("owner-key"),
    );
    let path = home.config(&config);
    let text = std::fs::read_to_string(&path).expect("read");
    let text = text.replacen("[recording]\n", &format!("[recording]\n{recording}\n"), 1);
    std::fs::write(&path, text).expect("written");
    let mut command = uterm_server(&home, &path);
    for variable in ["http_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        command.env(variable, format!("http://{hostile}"));
    }
    // Nor does it make an exception.
    command.env("NO_PROXY", "*").env("no_proxy", "*");
    let server = Process::watch(command).await;
    let admin = std::fs::read_to_string(home.path().join("token")).expect("a token");
    let admin = admin.trim();
    let hook = json!({"url": "https://hook.invalid/in"});
    let hooks = "/api/sessions/main/webhooks";
    let (status, answer) = call(&server.url, "POST", hooks, admin, Some(hook)).await;
    assert!((200..300).contains(&status), "{status} {answer}");
    // Finding its address may have taken longer than the shell to start.
    let note = json!({"label": "here"});
    let path = "/api/sessions/main/annotate";
    let (status, answer) = call(&server.url, "POST", path, admin, Some(note)).await;
    assert!((200..300).contains(&status), "{status} {answer}");
    let browser = browse(&server, "main", admin, "none").await;
    for (pid, mode) in [(77, "capture"), (78, "notify")] {
        let login = json!({
            "event": "open", "username": "ada", "tty": "/dev/pts/3", "pid": pid, "mode": mode,
            "capture_socket": home.path().join(format!("uterm-cap-{pid}.sock")),
        });
        let notify = UnixStream::connect(home.path().join("pam.sock")).await;
        let login = format!("{login}\n");
        let sent = notify.expect("connected").write_all(login.as_bytes()).await;
        sent.expect("told");
    }
    for want in [
        "recording.invalid:443 ",
        "relay.invalid:443 ",
        "owner.invalid:443 ",
        "policy.invalid:443 ",
        "audit.invalid:443 ",
        "telemetry.invalid:443 ",
        "registry.invalid:443 ",
        "hook.invalid:443 ",
    ] {
        until(want, || async {
            let asked = asked.lock().expect("not poisoned");
            let found = asked.iter().find(|line| line.starts_with(want));
            found.is_some_and(|line| line.ends_with(" true"))
        })
        .await;
    }
    drop(browser);
    assert_kept(&server.stop().await, &[]);
    let astray = astray.lock().expect("not poisoned");
    assert_eq!(*astray, Vec::<String>::new());
}

#[tokio::test]
async fn credentials_that_are_taken_are_not_written_down() {
    let home = Home::new();
    let service = broken_service().await;
    // As a URL can carry them: before the host and in the query.
    let hook = |what: &str| {
        let secret = secret(what);
        format!("url = \"http://u:{secret}@{service}/{what}?key={secret}\"")
    };
    let recording = format!(
        "enabled_by_default = true\nstore_type = \"webhook\"\nflush_batch_size = 1\n\
         webhook_{}\nwebhook_secret = \"{}\"",
        hook("recording"),
        secret("recording-key"),
    );
    // The login has a tenant, for only one that has makes API keys.
    let config = format!(
        "[auth]\nmode = \"dev_token\"\njwt_tenant_claim = \"sub\"\napi_keys_enabled = true\n\
         [control_plane]\nbackend = \"sqlite\"\ndatabase_url = \"sqlite:///{}/{}.db\"\n\
         [pam]\nnotify_socket = \"{}/pam.sock\"\nrelay_url = \"http://{service}\"\n\
         relay_token = \"{}\"\nmode = \"capture\"\nrequire_peer_uids = [{}]\n\
         capture_owner = \"hook\"\ncapture_owner_hook_{}\ncapture_owner_hook_secret = \"{}\"\n\
         [governance]\nbehavioral_fail_open = true\nbehavioral_audit_interval_s = 0.2\n\
         policy_webhook_{}\npolicy_webhook_secret = \"{}\"\n\
         behavioral_audit_{}\nbehavioral_audit_secret = \"{}\"\n\
         telemetry_webhook_{}\ntelemetry_webhook_secret = \"{}\"\n\
         registry_webhook_{}\nregistry_webhook_secret = \"{}\"\n\
         [[sessions]]\nsession_id = \"main\"\nconnector_type = \"shell\"\ninput_mode = \"open\"\n\
         tenant_id = \"dev-user\"\n",
        home.path().display(),
        secret("database"),
        home.path().display(),
        secret("relay"),
        rustix::process::geteuid().as_raw(),
        hook("owner"),
        secret("owner-key"),
        hook("policy"),
        secret("policy-key"),
        hook("audit"),
        secret("audit-key"),
        hook("telemetry"),
        secret("telemetry-key"),
        hook("registry"),
        secret("registry-key"),
    );
    let server = Process::start(&home, &recording, &config).await;
    let url = server.url.clone();
    let admin = std::fs::read_to_string(home.path().join("token")).expect("a token");
    let admin = admin.trim().to_owned();
    let post = |path: &'static str, body: Value| {
        let (url, admin) = (url.clone(), admin.clone());
        async move {
            let (status, answer) = call(&url, "POST", path, &admin, Some(body)).await;
            (status, answer, path)
        }
    };
    let made = |(status, answer, path): (u16, Value, &str)| {
        assert!((200..300).contains(&status), "{path}: {status} {answer}");
        answer
    };

    let key = made(post("/api/keys", json!({"name": "k", "scopes": ["admin"]})).await);
    let key = text(&key, "key");
    let hooked = json!({
        "url": format!("http://{service}/hook?key={}", secret("hook")),
        "secret": secret("hook-key"),
    });
    made(post("/api/sessions/main/webhooks", hooked).await);
    // The shell may have said all it says by itself.
    made(post("/api/sessions/main/annotate", json!({"label": "here"})).await);
    let mode = json!({"input_mode": "hijack"});
    made(post("/api/sessions/main/mode", mode).await);
    made(post("/api/sessions/main/mode", json!({"input_mode": "open"})).await);
    let (one, first) = browse(&server, "main", &admin, &secret("resume")).await;
    drop(one);
    let (browser, second) = browse(&server, "main", &admin, &first).await;

    server.says("ws_browser_resumed").await;
    server.says("behavioral_audit_webhook_failed").await;
    drop(browser);

    // A login whose owner has to be asked for.
    let login = json!({
        "event": "open", "username": "ada", "tty": "/dev/pts/3", "pid": 77, "mode": "capture",
        "capture_socket": home.path().join("uterm-cap-77.sock"),
    });
    let mut notify = UnixStream::connect(home.path().join("pam.sock"))
        .await
        .expect("connected");
    let login = format!("{login}\n");
    notify.write_all(login.as_bytes()).await.expect("told");
    drop(notify);

    // Sessions that cannot connect, to where nothing listens.
    let password = secret("password");
    for (kind, settings) in [
        ("telnet", json!({"host": "127.0.0.1", "port": 1})),
        (
            "ssh",
            json!({"host": "127.0.0.1", "port": 1, "username": "u", "password": password,
                "insecure_no_host_check": true}),
        ),
        (
            "websocket",
            json!({"url": format!("ws://u:{password}@127.0.0.1:1/x?token={password}")}),
        ),
    ] {
        let mut body = settings;
        body["connector_type"] = kind.into();
        let (status, answer, _) = post("/api/connect", body).await;
        assert!(status < 500, "{kind}: {status} {answer}");
    }

    let tunnel = made(post("/api/tunnels", json!({"tunnel_type": "terminal"})).await);
    let (id, worker) = (text(&tunnel, "tunnel_id"), text(&tunnel, "worker_token"));
    let mut secrets = vec![
        ("development token", admin.clone()),
        ("API key", key.clone()),
        ("tunnel worker token", worker.clone()),
        ("resume token", first),
        ("next resume token", second),
    ];
    let agent = websocket(&url, &format!("/tunnel/{id}"), &worker).await;
    let agent = agent.expect("the agent is let in");
    for link in ["share_url", "control_url"] {
        let link = text(&tunnel, link);
        let (_, invite) = link.split_once("?invite=").expect("an invite");
        let path = format!("/s/{id}?invite={invite}");
        let (status, head, _) = ask(&url, "GET", &path, &[], None).await;
        assert_eq!(status, 302, "{head}");
        let cookie = head.split_once("set-cookie: ").expect("a cookie").1;
        let cookie = cookie.split(';').next().unwrap_or_default().to_owned();
        let headers = [("cookie", cookie.as_str())];
        let path = format!("/api/sessions/{id}");
        let (status, _, body) = ask(&url, "GET", &path, &headers, None).await;
        assert_eq!(status, 200, "{body}");
        let (_, token) = cookie.split_once('=').expect("a value");
        secrets.push(("invite", invite.to_owned()));
        secrets.push(("share cookie", token.to_owned()));
        // Used up.
        let path = format!("/s/{id}?invite={invite}");
        ask(&url, "GET", &path, &[], None).await;
    }
    ask(
        &url,
        "GET",
        &format!("/s/{id}?invite={}", secret("invite")),
        &[],
        None,
    )
    .await;
    for (_, credential) in secrets.clone() {
        present(&url, "main", &credential).await;
        present(&url, &id, &credential).await;
    }
    for session in ["main", id.as_str()] {
        present(&url, session, &secret("presented")).await;
    }
    let private_path = format!("/{}", secret("path"));
    let request_id = secret("request-id");
    ask(
        &url,
        "GET",
        &private_path,
        &[("x-request-id", &request_id)],
        None,
    )
    .await;
    ask(
        &url,
        "GET",
        "/healthz",
        &[
            ("baggage", "item=hunter2-private"),
            ("tracestate", "vendor=hunter2-private"),
        ],
        None,
    )
    .await;
    drop(agent);

    // Each service was asked, and its failure reported.
    for report in [
        "http_request ",
        "authn_denied",
        "telemetry_webhook_failed",
        "recording_webhook_write_failed",
        "pam_integration_started",
        "pam_capture_owner_hook_failed",
        "webhook_delivery_",
        "tunnel_token_validation_failed",
        "node_registry",
    ] {
        server.says(report).await;
    }
    assert_kept(&server.stop().await, &secrets);
}

#[tokio::test]
async fn credentials_that_are_refused_are_not_written_down() {
    let service = broken_service().await;
    let bad = secret("webhook");
    let providers = [
        ("identity_provider = \"local\"", "jwt_auth_failed"),
        ("identity_provider = \"webhook\"", "webhook_auth_failed"),
    ];
    for (provider, report) in providers {
        let home = Home::new();
        let config = format!(
            "[auth]\nmode = \"jwt\"\njwt_public_key_pem = \"{}\"\nworker_bearer_token = \"{}\"\n\
             api_keys_enabled = true\n{provider}\n\
             webhook_idp_url = \"http://u:{bad}@{service}/idp?key={bad}\"\n\
             webhook_idp_secret = \"{bad}\"\n\
             [governance]\nauthz_webhook_url = \"http://u:{bad}@{service}/authz?key={bad}\"\n\
             authz_webhook_secret = \"{bad}\"\n\
             [[sessions]]\nsession_id = \"main\"\nauto_start = false\n",
            secret("jwt"),
            secret("worker"),
        );
        let server = Process::start(&home, "", &config).await;
        // Something like a token, too: it gets further before it is refused.
        let part = |claims: Value| URL_SAFE_NO_PAD.encode(claims.to_string());
        let (head, claims) = (part(json!({"alg": "HS256"})), part(json!({"sub": "x"})));
        let forged = format!("{head}.{claims}.{MARK}");
        for credential in [secret("presented"), secret("worker"), forged] {
            present(&server.url, "main", &credential).await;
        }
        server.says(report).await;
        assert_kept(&server.stop().await, &[]);
    }
}

/// Where the database is can name an account, so a server that cannot open it
/// does not say.
#[tokio::test]
async fn a_database_that_cannot_be_opened_is_not_written_down() {
    let home = Home::new();
    let directory = home.path().display().to_string();
    std::fs::create_dir(home.path().join(secret("database"))).expect("created");
    for url in [
        // A directory.
        format!("sqlite:///{directory}/{}", secret("database")),
        // What is no directory in the way of it.
        format!(
            "sqlite:///{directory}/server.toml/{}.db",
            secret("database")
        ),
        format!("sqlite://{}@host/x.db", secret("database")),
        // Another kind of database.
        format!("postgres://user:{}@host/x", secret("database")),
    ] {
        let config = home.config(&format!(
            "[control_plane]\nbackend = \"sqlite\"\ndatabase_url = \"{url}\"\n{NO_SESSIONS}"
        ));
        let output = within(uterm_server(&home, &config).output()).await;
        let output = output.expect("ran");
        assert!(!output.status.success(), "{url}");
        let said = [output.stdout, output.stderr].concat();
        let said = String::from_utf8(said).expect("text");
        assert!(!said.is_empty());
        assert_kept(&said, &[]);
    }
}

#[tokio::test]
async fn the_sdk_admits_request_logs_by_consent_and_sampling() {
    for (setting, value, admitted) in [
        ("PROVIDE_CONSENT_LEVEL", "full", true),
        ("PROVIDE_CONSENT_LEVEL", "none", false),
        ("PROVIDE_SAMPLING_LOGS_RATE", "0", false),
    ] {
        let home = Home::new();
        let mut command = uterm_server(&home, &home.config(""));
        command
            .env("PROVIDE_CONSENT_LEVEL", "full")
            .env("PROVIDE_SAMPLING_LOGS_RATE", "1")
            .env(setting, value);
        let server = Process::watch(command).await;
        let (status, _, _) = ask(&server.url, "GET", "/healthz", &[], None).await;
        assert_eq!(status, 200);
        let logs = server.stop().await;
        assert_eq!(
            logs.contains("http_request method=GET route=/healthz "),
            admitted,
            "{setting}={value}"
        );
    }
}
