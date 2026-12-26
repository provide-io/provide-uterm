// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sections of the corpus that say what one whole server does.

use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use super::*;
use crate::cli::{HostedOptions, HostedServer};
use crate::controlchannel::Chunk;
use crate::gui::MemoryGraphicalSession;
use crate::hub::new_real_clock;
use crate::server::{encode_message, FrameReader};
use crate::serverauth::sign_hs256;
use crate::serverconfig::{config_from_mapping, LoadOptions};

type Socket = WebSocketStream<TcpStream>;
type Headers = Vec<(&'static str, String)>;

/// Longest any one step may take, and less than a visit is left alone for.
const WAIT: Duration = Duration::from_secs(20);
const WORKER: &str = "test-worker-token-of-forty-characters-ok"; // pragma: allowlist secret
const SIGNING_KEY: &str = "test-signing-key-of-forty-characters-okay"; // pragma: allowlist secret

async fn within<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(WAIT, future).await.expect("in time")
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let waiting = async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let waited = tokio::time::timeout(WAIT, waiting).await;
    assert!(waited.is_ok(), "never: {what}");
}

/// What is told to one end of a socket.
struct Told {
    socket: Socket,
    frames: FrameReader,
}

impl Told {
    fn new(socket: Socket) -> Self {
        let frames = FrameReader::new(1 << 20);
        Self { socket, frames }
    }

    /// The control frames of the next message, or how the server closed.
    async fn next(&mut self) -> Result<Vec<Value>, Value> {
        loop {
            match within(self.socket.next()).await.unwrap().unwrap() {
                Message::Text(text) => {
                    let chunks = self.frames.read(&text).unwrap().into_iter();
                    let frames = chunks.filter_map(|chunk| match chunk {
                        Chunk::Control(frame) => Some(Value::Object(frame)),
                        _ => None,
                    });
                    return Ok(frames.collect());
                }
                Message::Close(Some(close)) => {
                    let code = u16::from(close.code);
                    return Err(json!({"code": code, "reason": close.reason.as_str()}));
                }
                _ => {}
            }
        }
    }

    async fn first(&mut self, kind: &str) -> Value {
        loop {
            let frames = self.next().await.unwrap();
            if let Some(frame) = frames.into_iter().find(|frame| frame["type"] == kind) {
                return frame;
            }
        }
    }
}

struct Server {
    state: AppState,
    address: String,
    worker: Told,
    _dir: tempfile::TempDir,
    stop: oneshot::Sender<()>,
    running: JoinHandle<()>,
}

impl Server {
    /// One of the reference's configurations, with a worker for `s1`.
    async fn start(mut document: Value, tokens: TokenRecord) -> Self {
        let dir = tempfile::tempdir().unwrap();
        document["auth"]["worker_bearer_token"] = WORKER.into();
        document["recording"] = json!({"store_type": "memory"});
        document["profiles"] = json!({"directory": dir.path().to_str().unwrap()});
        for session in document["sessions"].as_array_mut().unwrap() {
            session["connector_type"] = "shell".into();
            session["auto_start"] = false.into();
            session["input_mode"] = "hijack".into();
        }
        let ConfigValue::Table(document) = ConfigValue::from(&document) else {
            panic!("not a table");
        };
        let config = config_from_mapping(&document, &LoadOptions::default()).unwrap();
        let options = HostedOptions {
            port: Some(0),
            ..HostedOptions::default()
        };
        let server = HostedServer::start(config, options).await.unwrap();
        let state = server.state().clone();
        state.tunnels.put_token("s1", tokens);
        let address = server.base_url().replace("http://", "");
        let (stop, stopped) = oneshot::channel();
        let running = tokio::spawn(async {
            let stopped = async {
                let _ = stopped.await;
            };
            server.serve(stopped).await.unwrap();
        });
        let headers = vec![("authorization", format!("Bearer {WORKER}"))];
        let socket = connect(&address, "/ws/worker/s1/term", &headers).await;
        let mut worker = Told::new(socket);
        let hello = json!({"type": "worker_hello", "input_mode": "hijack", "protocol_version": 1,
            "capabilities": {}});
        let hello = Message::text(encode_message(hello.as_object().unwrap()));
        worker.socket.send(hello).await.unwrap();
        worker.first("snapshot_req").await;
        until("the hello", || {
            let worker = state.hub.registry().get("s1").unwrap();
            worker.hello_applied
        })
        .await;
        Self {
            state,
            address,
            worker,
            _dir: dir,
            stop,
            running,
        }
    }

    async fn end(self) {
        drop(self.worker);
        let _ = self.stop.send(());
        within(self.running).await.unwrap();
    }

    async fn ask(
        &self,
        method: &str,
        path: &str,
        headers: &Headers,
        body: &Value,
    ) -> (u16, String) {
        let request = request(&self.address, method, path, headers, body);
        within(exchange(self.address.clone(), request)).await
    }

    fn visits(&self) -> Vec<Arc<Visit>> {
        let table = lock(&self.state.visits.table);
        table.open.values().flatten().cloned().collect()
    }

    /// What the worker was told to do since it was last asked.
    async fn told_worker(&mut self) -> Vec<Value> {
        let worker = self.state.hub.registry().get("s1");
        let Some(worker) = worker.and_then(|state| state.worker_ws) else {
            return Vec::new();
        };
        let mark = json!({"type": "marked"});
        let mark = encode_message(mark.as_object().unwrap());
        worker.socket().send_text(&mark).await.unwrap();
        let mut actions = Vec::new();
        loop {
            for frame in self.worker.next().await.unwrap() {
                if frame["type"] == "marked" {
                    return actions;
                }
                if frame["type"] == "control" {
                    actions.push(frame["action"].clone());
                }
            }
        }
    }
}

async fn connect(address: &str, path: &str, headers: &Headers) -> Socket {
    let url = format!("ws://{address}{path}");
    let mut request = url.into_client_request().unwrap();
    for (name, value) in headers {
        let value = HeaderValue::from_str(value).unwrap();
        request.headers_mut().append(*name, value);
    }
    let stream = TcpStream::connect(address).await.unwrap();
    let connecting = tokio_tungstenite::client_async(request, stream);
    within(connecting).await.unwrap().0
}

fn request(address: &str, method: &str, path: &str, headers: &Headers, body: &Value) -> String {
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nhost: {address}\r\nconnection: close\r\n");
    for (name, value) in headers {
        request.extend([name, ": ", value, "\r\n"]);
    }
    let body = if body.is_null() {
        String::new()
    } else {
        request += "content-type: application/json\r\n";
        body.to_string()
    };
    request + &format!("content-length: {}\r\n\r\n{body}", body.len())
}

/// The status, and the body as it came, in its chunks if it has any.
async fn exchange(address: String, request: String) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

fn json_of(body: &str) -> Value {
    serde_json::from_str(body).unwrap()
}

// -- leases ----------------------------------------------------------------

fn now_s() -> f64 {
    new_real_clock().wall().floor()
}

/// The headers of somebody whose sign-in ends in a while.
fn signed_in(by: &Value, now: f64) -> Headers {
    let claims = json!({
        "sub": by["subject"], "roles": [by["role"]], "tenant_id": by["tenant"],
        "iss": "i", "aud": "a", "scope": "*", "exp": now + by["ends_in_s"].as_f64().unwrap(),
    });
    let claims = claims.as_object().unwrap();
    let token = sign_hs256(claims, SIGNING_KEY);
    let mut headers = vec![("authorization", format!("Bearer {token}"))];
    if let Some(link) = by["link"].as_str() {
        headers.push(("cookie", format!("uterm_tunnel_s1={link}")));
    }
    headers
}

fn body_of(how: &str) -> Value {
    match how {
        "acquire" | "heartbeat" => json!({"lease_s": 600}),
        "send" => json!({"keys": "x"}),
        "step" => json!({}),
        "gui/click" => json!({"x": 1, "y": 1}),
        "gui/click with no such button" => json!({"button": "x"}),
        "gui/type" => json!({"text": "x"}),
        "gui/key" => json!({"key_name": "Enter"}),
        "gui/drag" => json!({"start_x": 1, "start_y": 1, "end_x": 2, "end_y": 2}),
        "snapshot?wait_ms=50" | "events" | "gui/screenshot" => Value::Null,
        _ => panic!("{how}?"),
    }
}

/// How long the lease is good by the sign-in that it is held with.
async fn lasts_s(server: &Server, now: f64) -> Value {
    let visits = &server.state.visits;
    let of_session = visits.of("s1").into_iter();
    let leases: Vec<_> = of_session
        .filter(|visit| visit.door == Door::Lease)
        .collect();
    for lease in &leases {
        visits.look(lease, &mut Patience::default()).await;
    }
    let Some(lease) = leases.first().filter(|lease| lease.end().is_none()) else {
        return Value::Null;
    };
    json!(lease.who().principal.unwrap().signed_in_until.unwrap() - now)
}

#[tokio::test]
async fn leases_golden() {
    let corpus = corpus();
    for row in rows(&corpus, "leases", 17) {
        let name = &row["name"];
        let tokens = TokenRecord {
            control_token_hash: hash_token("drive"),
            expires_at: f64::INFINITY,
            ..TokenRecord::default()
        };
        let config = json!({
            "auth": {
                "mode": "jwt", "jwt_public_key_pem": SIGNING_KEY, "jwt_algorithms": ["HS256"],
                "jwt_issuer": "i", "jwt_audience": "a", "clock_skew_seconds": 0,
            },
            "sessions": [{"session_id": "s1", "visibility": "operator", "owner": "alice",
                "tenant_id": "acme"}],
        });
        let server = Box::pin(Server::start(config, tokens)).await;
        let hub = &server.state.hub;
        let console = Arc::new(MemoryGraphicalSession::new(9, 9));
        let end = hub.registry().session_end("s1");
        assert!(hub.registry().attach_console("s1", console, &end).is_ok());
        let (now, mut lease) = (now_s(), String::new());
        for step in row["steps"].as_array().unwrap() {
            let how = step["how"].as_str().unwrap();
            if step["by"].is_null() {
                assert_eq!(how, "the links are revoked");
                server.state.tunnels.delete_token("s1");
                server.state.visits.session_changed("s1");
            } else {
                let headers = signed_in(&step["by"], now);
                let body = body_of(how);
                let method = if body.is_null() { "GET" } else { "POST" };
                let asked = how.trim_end_matches(" with no such button");
                let path = if how == "acquire" {
                    "/worker/s1/hijack/acquire".to_owned()
                } else {
                    format!("/worker/s1/hijack/{lease}/{asked}")
                };
                let (status, answer) = server.ask(method, &path, &headers, &body).await;
                assert_eq!(status, step["status"], "{name}: {how}: {answer}");
                if how == "acquire" {
                    lease = text(&json_of(&answer)["hijack_id"]).unwrap();
                }
            }
            assert_eq!(
                lasts_s(&server, now).await,
                step["lasts_s"],
                "{name}: {how}"
            );
        }
        server.end().await;
    }
}

// -- one thing after the other ---------------------------------------------

/// What somebody has open, and how to learn what became of it.
enum Kept {
    Socket(Box<Told>),
    Request(JoinHandle<(u16, String)>),
    Lease,
}

struct Replay {
    server: Server,
    key: Value,
    kept: BTreeMap<String, (Arc<Visit>, Kept)>,
}

impl Replay {
    fn headers(&self, step: &Value) -> Headers {
        let person = &step["person"];
        let mut headers = Vec::new();
        if person.is_string() {
            headers.push(("x-api-key", text(&self.key["key"]).unwrap()));
        }
        for (name, field) in [
            ("x-uterm-principal", "subject"),
            ("x-uterm-role", "role"),
            ("x-uterm-tenant", "tenant"),
        ] {
            if let Some(value) = person[field].as_str() {
                headers.push((name, value.to_owned()));
            }
        }
        if let Some(link) = step["link"].as_str() {
            headers.push(("cookie", format!("uterm_tunnel_s1={link}")));
        }
        headers
    }

    /// The one visit that is not of anything kept.
    async fn newest(&self) -> Arc<Visit> {
        let mut found = None;
        until("a visit", || {
            let visits = self.server.visits().into_iter();
            let is_new = |visit: &Arc<Visit>| {
                let mut kept = self.kept.values();
                !kept.any(|(known, _)| known.number == visit.number)
            };
            found = visits.filter(is_new).max_by_key(|visit| visit.number);
            let judge = &self.server.state.visits.judge;
            found.as_ref().is_some_and(|visit| judge.let_in(visit))
        })
        .await;
        found.unwrap()
    }

    async fn step(&mut self, step: &Value) {
        let path = step["path"].as_str().unwrap();
        let headers = self.headers(step);
        let kept = if let Some(method) = step["method"].as_str() {
            let key = text(&self.key["key_id"]).unwrap_or_default();
            let path = path.replace("{key_id}", &key);
            // The name of who takes a lease does not matter.
            let body = if path.ends_with("/acquire") {
                json!({"owner": "x"})
            } else {
                step["body"].clone()
            };
            let (status, answer) = self.server.ask(method, &path, &headers, &body).await;
            assert_eq!(status, step["status"], "{answer}");
            if path == "/api/keys" {
                self.key = json_of(&answer);
            }
            Kept::Lease
        } else if path.starts_with("/ws/") {
            let socket = connect(&self.server.address, path, &headers).await;
            let mut told = Told::new(socket);
            assert_eq!(told.first("hello").await["role"], step["role"]);
            Kept::Socket(Box::new(told))
        } else {
            let address = self.server.address.clone();
            let request = request(&address, "GET", path, &headers, &Value::Null);
            Kept::Request(tokio::spawn(exchange(address, request)))
        };
        if let Some(name) = step["keep"].as_str() {
            let visit = self.newest().await;
            self.kept.insert(name.to_owned(), (visit, kept));
        }
        let ended = step["ended"].as_object().unwrap();
        for (name, how) in ended {
            let (visit, kept) = self.kept.remove(name).unwrap();
            until(name, || visit.end().is_some()).await;
            assert_eq!(&self.became(&visit, kept).await, how, "{name}");
        }
        for (name, (visit, _)) in &self.kept {
            let mut patience = Patience::default();
            self.server.state.visits.look(visit, &mut patience).await;
            assert_eq!(visit.end(), None, "{name}");
        }
        assert_eq!(json!(self.server.told_worker().await), step["worker"]);
    }

    async fn became(&self, visit: &Visit, kept: Kept) -> Value {
        match kept {
            Kept::Lease => {
                let is_over = || {
                    let mut visits = self.server.visits().into_iter();
                    !visits.any(|other| other.number == visit.number)
                };
                until("the end of a lease", is_over).await;
                json!({})
            }
            Kept::Socket(mut told) => loop {
                if let Err(close) = told.next().await {
                    return close;
                }
            },
            Kept::Request(asking) => {
                let (status, body) = within(asking).await.unwrap();
                if status != 200 {
                    return json!({"status": status, "detail": json_of(&body)["detail"]});
                }
                let last = body.rsplit_once("data: ").unwrap().1;
                let (event, _) = last.split_once("\n\n").unwrap();
                json!({"status": status, "event": json_of(event)})
            }
        }
    }
}

#[tokio::test]
async fn scenarios_golden() {
    let corpus = corpus();
    for scenario in rows(&corpus, "scenarios", 6) {
        let config = json!({
            "auth": {"mode": "header", "header_mode_acknowledged": true, "api_keys_enabled": true},
            "sessions": corpus["wire"],
        });
        let tokens = TokenRecord {
            tunnel_type: "terminal".to_owned(),
            expires_at: f64::INFINITY,
            ..links("watch", "drive")
        };
        let mut replay = Replay {
            server: Box::pin(Server::start(config, tokens)).await,
            key: Value::Null,
            kept: BTreeMap::new(),
        };
        for step in scenario["steps"].as_array().unwrap() {
            println!("{}: {}", scenario["name"], step["what"]);
            Box::pin(replay.step(step)).await;
        }
        for (_, (visit, kept)) in replay.kept {
            // A request that still waits has to end some day.
            visit.finish(End::new(Cause::Changed));
            if let Kept::Request(asking) = kept {
                within(asking).await.unwrap();
            }
        }
        replay.server.end().await;
    }
}
