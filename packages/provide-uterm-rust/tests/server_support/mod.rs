// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A running server on an ephemeral loopback port, and a client for it.
//!
//! ```ignore
//! mod server_support;
//! use server_support::TestServer;
//!
//! let server = TestServer::start(server_support::config()).await;
//! server.add_session("demo", Some("alice"), "private");
//! let reply = server.get("/api/sessions/demo", &server.tokens.admin).await;
//! assert_eq!(reply.status, 200);
//! let socket = server.websocket("/ws/browser/demo/term", &server.tokens.viewer).await;
//! server.stop().await;
//! ```
//!
//! Authentication is the real JWT one: [`token`] signs a token for anybody.

#![cfg(test)]
// Reason: each test binary uses its own part of this shared module.
#![allow(dead_code, unreachable_pub)]

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac as _};
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{MemoryRegistry, Server, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::{
    ConfigValue, ConnectorTypes, Secret, SessionDefinition, UtermServerConfig,
};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::WebSocketStream;

/// Longest any one step of a test may take.
pub const WAIT: Duration = Duration::from_secs(10);
/// What [`token`] signs with.
const SIGNING_KEY: &str = "test-signing-key-of-forty-characters-okay"; // pragma: allowlist secret
/// The bearer token of workers.
pub const WORKER_TOKEN: &str = "test-worker-token-of-forty-characters-ok"; // pragma: allowlist secret

/// `future`, which must not take longer than [`WAIT`].
pub async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(WAIT, future).await.unwrap()
}

/// A configuration in JWT mode on loopback, without sessions.
pub fn config() -> UtermServerConfig {
    let mut config = UtermServerConfig::default();
    config.sessions.clear();
    config.auth.mode = "jwt".to_owned();
    config.auth.jwt_public_key_pem = Some(Secret::new(SIGNING_KEY.to_owned()));
    config.auth.worker_bearer_token = Some(Secret::new(WORKER_TOKEN.to_owned()));
    config
}

/// A token for `subject` with one role and any further claims, such as
/// `{"scope": "session.read"}`.
pub fn token(subject: &str, role: &str, extra: Value) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut claims = json!({
        "sub": subject,
        "roles": [role],
        "iss": "provide-uterm",
        "aud": "provide-uterm-server",
        "iat": now.as_secs(),
        "exp": now.as_secs() + 3600,
    });
    if let (Some(claims), Value::Object(extra)) = (claims.as_object_mut(), extra) {
        claims.extend(extra);
    }
    let encode = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
    let head = encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let input = format!("{head}.{}", encode(claims.to_string().as_bytes()));
    let mut mac = Hmac::<Sha256>::new_from_slice(SIGNING_KEY.as_bytes()).unwrap();
    mac.update(input.as_bytes());
    format!("{input}.{}", encode(&mac.finalize().into_bytes()))
}

/// Bearer tokens for one caller of each role.
pub struct Tokens {
    /// `admin1`.
    pub admin: String,
    /// `oper1`.
    pub operator: String,
    /// `view1`.
    pub viewer: String,
}

/// A response.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    /// Names in lower case, in the order received.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        headers.find_map(|(key, value)| (key == name).then_some(value.as_str()))
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }
}

/// A session definition; fields may be overridden.
pub fn session(id: &str, owner: Option<&str>, visibility: &str) -> SessionDefinition {
    let document = json!({
        "session_id": id, "connector_type": "shell", "owner": owner, "visibility": visibility,
    });
    let known = ConnectorTypes::default();
    SessionDefinition::from_value(&ConfigValue::from(&document), &known).unwrap()
}

/// A server that stops when told to or when dropped.
pub struct TestServer {
    /// `http://127.0.0.1:port`.
    pub base_url: String,
    pub address: SocketAddr,
    pub tokens: Tokens,
    pub server: Server,
    pub registry: Arc<MemoryRegistry>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl TestServer {
    /// Starts a server over a [`MemoryRegistry`] with the config's sessions.
    pub async fn start(config: UtermServerConfig) -> Self {
        Self::start_with(config, |builder| builder).await
    }

    /// [`TestServer::start`] with a say in how the server is built.
    pub async fn start_with(
        config: UtermServerConfig,
        customize: impl FnOnce(ServerBuilder) -> ServerBuilder,
    ) -> Self {
        let registry = Arc::new(MemoryRegistry::new());
        let server = customize(builder(config, &registry)).build();
        Self::run(server, registry).await
    }

    /// Starts an already built server.
    pub async fn run(server: Server, registry: Arc<MemoryRegistry>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self::on(listener, server, registry)
    }

    /// Starts an already built server at an address that is known already.
    pub fn on(listener: TcpListener, server: Server, registry: Arc<MemoryRegistry>) -> Self {
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let serving = server.clone().serve(listener, async move {
            let _ = stopped.await;
        });
        Self {
            base_url: format!("http://{address}"),
            address,
            tokens: Tokens {
                admin: token("admin1", "admin", json!({})),
                operator: token("oper1", "operator", json!({})),
                viewer: token("view1", "viewer", json!({})),
            },
            server,
            registry,
            stop: Some(stop),
            task: tokio::spawn(serving),
        }
    }

    /// Adds a session to the registry.
    pub fn add_session(&self, id: &str, owner: Option<&str>, visibility: &str) {
        self.registry.insert(session(id, owner, visibility));
    }

    /// A session of a tenant.
    pub fn add_session_of(&self, tenant: &str, id: &str, owner: Option<&str>, visibility: &str) {
        let mut session = session(id, owner, visibility);
        session.tenant_id = Some(tenant.to_owned());
        self.registry.insert(session);
    }

    /// GET as the holder of `token`; an empty one is nobody.
    pub async fn get(&self, path: &str, token: &str) -> Reply {
        self.send("GET", path, token, None).await
    }

    /// Any request with an optional JSON body.
    pub async fn send(&self, method: &str, path: &str, token: &str, body: Option<&Value>) -> Reply {
        let body = body.map(Value::to_string).unwrap_or_default();
        let mut headers = Vec::new();
        let bearer = format!("Bearer {token}");
        if !token.is_empty() {
            headers.push(("Authorization", bearer.as_str()));
        }
        if !body.is_empty() {
            headers.push(("Content-Type", "application/json"));
        }
        self.raw(method, path, &headers, &body).await
    }

    /// Any request with exactly these headers besides `Host`,
    /// `Content-Length` and `Connection`.
    pub async fn raw(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Reply {
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\n", self.address);
        for (name, value) in headers {
            request.extend([name, ": ", value, "\r\n"]);
        }
        let length = body.len().to_string();
        request.extend([
            "Content-Length: ",
            &length,
            "\r\nConnection: close\r\n\r\n",
            body,
        ]);
        let mut stream = within(TcpStream::connect(self.address)).await.unwrap();
        // The server may answer and hang up before it has read it all.
        let _ = within(stream.write_all(request.as_bytes())).await;
        let mut answer = Vec::new();
        let _ = within(stream.read_to_end(&mut answer)).await;
        parse(&answer)
    }

    /// Opens a WebSocket as the holder of `token`, or returns the refusal's
    /// status and body.
    pub async fn websocket(
        &self,
        path: &str,
        token: &str,
    ) -> Result<WebSocketStream<TcpStream>, (u16, String)> {
        let bearer = format!("Bearer {token}");
        let headers: &[(&'static str, &str)] = if token.is_empty() {
            &[]
        } else {
            &[("authorization", &bearer)]
        };
        self.websocket_with(path, headers).await
    }

    /// [`TestServer::websocket`] with any headers.
    pub async fn websocket_with(
        &self,
        path: &str,
        headers: &[(&'static str, &str)],
    ) -> Result<WebSocketStream<TcpStream>, (u16, String)> {
        let url = format!("ws://{}{path}", self.address);
        let mut request = url.into_client_request().unwrap();
        for (name, value) in headers {
            let value = HeaderValue::from_bytes(value.as_bytes()).unwrap();
            request.headers_mut().append(*name, value);
        }
        let stream = TcpStream::connect(self.address).await.unwrap();
        match within(tokio_tungstenite::client_async(request, stream)).await {
            Ok((socket, _)) => Ok(socket),
            Err(WsError::Http(response)) => {
                let body = response.body().clone().unwrap_or_default();
                let body = String::from_utf8_lossy(&body).into_owned();
                Err((response.status().as_u16(), body))
            }
            Err(error) => panic!("handshake failed: {error}"),
        }
    }

    /// Asks the server to stop and waits until it has.
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        tokio::time::timeout(WAIT * 2, &mut self.task)
            .await
            .unwrap()
            .unwrap();
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A builder over a fresh hub; the config is validated like at startup.
pub fn builder(mut config: UtermServerConfig, registry: &Arc<MemoryRegistry>) -> ServerBuilder {
    validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
    let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    for session in &config.sessions {
        registry.insert(session.clone());
    }
    let registry = Arc::<MemoryRegistry>::clone(registry);
    ServerBuilder::new(config, core, registry).test_mode(false)
}

/// A response in the bytes of HTTP/1.1.
fn parse(answer: &[u8]) -> Reply {
    let split = answer.windows(4).position(|bytes| bytes == b"\r\n\r\n");
    let split = split.unwrap_or_else(|| panic!("no response: {answer:?}"));
    let (head, body) = (&answer[..split], &answer[split + 4..]);
    let head = String::from_utf8_lossy(head).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().and_then(|line| line.split(' ').nth(1));
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(": "))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
        .collect();
    let chunked = headers
        .iter()
        .any(|(name, value)| name == "transfer-encoding" && value == "chunked");
    let body = if chunked {
        unchunk(body)
    } else {
        body.to_vec()
    };
    Reply {
        status: status.unwrap().parse().unwrap(),
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn unchunk(mut rest: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    while let Some(line) = rest.windows(2).position(|bytes| bytes == b"\r\n") {
        let size = std::str::from_utf8(&rest[..line]).unwrap_or_default();
        let size = usize::from_str_radix(size, 16).unwrap_or(0);
        let start = line + 2;
        if size == 0 || rest.len() < start + size + 2 {
            break;
        }
        body.extend_from_slice(&rest[start..start + size]);
        rest = &rest[start + size + 2..];
    }
    body
}

/// The JSON object `value` is.
pub fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// A golden of the TypeScript corpus.
pub fn golden(name: &str) -> Value {
    let path = format!(
        "{}/../provide-uterm-ts/testdata/{name}_golden.json",
        env!("CARGO_MANIFEST_DIR")
    );
    // Python writes half a surrogate pair where it has one.
    provide_uterm::pycompat::loads(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The answer of a row of `webhookanswers` § `answer_limit`.
pub fn padded_answer(row: &Value) -> String {
    let mut answer = row["body"].as_str().unwrap().to_owned();
    let length = usize::try_from(row["padded_to"].as_u64().unwrap()).unwrap();
    answer.extend(std::iter::repeat_n(
        ' ',
        length.saturating_sub(answer.len()),
    ));
    answer
}
