// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The corpus `gatewaylogin`, asked of a real server, and what it leaves open.

use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderMap;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::keys::is_ordinary_sign_in;
use super::validate_gateways;
use crate::controlchannel::Chunk;
use crate::hub::ManualClock;
use crate::server::{
    encode_message, AppState, FrameReader, MemoryRegistry, ServerBuilder, ServerCore,
};
use crate::serverauth::{validate_startup, DevIdpOptions, Principal};
use crate::serverconfig::{
    config_from_mapping, ConfigValue, LoadOptions, Secret, UtermServerConfig,
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Longest any one step may take.
const WAIT: Duration = Duration::from_secs(20);

async fn within<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(WAIT, future).await.expect("in time")
}

fn corpus() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/gatewaylogin_golden.json"
    );
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn configured(document: &Value) -> UtermServerConfig {
    let ConfigValue::Table(table) = ConfigValue::from(document) else {
        panic!("not a table");
    };
    config_from_mapping(&table, &LoadOptions::default()).unwrap()
}

#[test]
fn startup_golden() {
    let corpus = corpus();
    let rows = corpus["startup"].as_array().unwrap();
    assert_eq!(rows.len(), 21);
    for row in rows {
        let mut config = configured(&row["config"]);
        if row["moved"] == true {
            let url = config.server.public_base_url.clone();
            config.server.assume_public_base_url(url);
        }
        let copy = config.clone();
        let got = validate_gateways(&config).err();
        assert_eq!(validate_gateways(&copy).err(), got);
        let got = got.map(|error| error.to_string());
        assert_eq!(json!(got), row["error"], "{}", row["name"]);
    }
}

#[test]
fn sign_ins_golden() {
    let corpus = corpus();
    let rows = corpus["sign_ins"].as_array().unwrap();
    assert_eq!(rows.len(), 13);
    for row in rows {
        let said = &row["principal"];
        let text = |name: &str| said[name].as_str().map(str::to_owned);
        let mut principal = Principal::new(text("subject_id").unwrap(), []);
        let scopes = said["scopes"].as_array().unwrap().iter();
        principal.scopes = scopes
            .map(|scope| scope.as_str().unwrap().to_owned())
            .collect();
        principal.tunnel_share = said["tunnel_share"] == true;
        principal.admin_session_scope = text("admin_session_scope");
        principal.link = text("link").map(|link| Arc::new(Principal::new(link, [])));
        assert_eq!(
            is_ordinary_sign_in(&principal),
            row["ordinary"],
            "{}",
            row["name"]
        );
    }
}

/// One server, and what is still open with it.
struct Server {
    state: AppState,
    clock: Arc<ManualClock>,
    address: String,
    dir: tempfile::TempDir,
    /// How many audit records were read.
    read: usize,
    kept: HashMap<String, Socket>,
    stop: oneshot::Sender<()>,
    running: tokio::task::JoinHandle<()>,
}

impl Server {
    async fn start(scenario: &Value, recheck_every: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut sessions = scenario["sessions"].clone();
        for session in sessions.as_array_mut().unwrap() {
            session["connector_type"] = "shell".into();
            session["auto_start"] = false.into();
        }
        let mut auth = scenario["auth"].clone();
        auth["mode"] = "header".into();
        auth["header_mode_acknowledged"] = true.into();
        let mut config = configured(&json!({
            "server": {"public_base_url": "https://uterm.example.com"},
            "auth": auth,
            "sessions": sessions,
            "audit": {
                "chain_enabled": true,
                "chain_file": dir.path().join("audit.jsonl").to_str().unwrap(),
            },
        }));
        let token = "test-worker-token-of-forty-characters-ok"; // pragma: allowlist secret
        config.auth.worker_bearer_token = Some(Secret::new(token.to_owned()));
        validate_startup(&mut config, &DevIdpOptions::default()).unwrap();
        validate_gateways(&config).unwrap();
        let clock = Arc::new(ManualClock::new(scenario["started_at"].as_f64().unwrap()));
        clock.set_step(0.0);
        let core = ServerCore::new(&config, Arc::<ManualClock>::clone(&clock), |_| {}).unwrap();
        let registry = Arc::new(MemoryRegistry::new());
        for session in &config.sessions {
            registry.insert(session.clone());
        }
        let server = ServerBuilder::new(config, core, registry)
            .gateway_recheck(recheck_every)
            .test_mode(false)
            .build();
        let state = server.state().clone();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (stop, stopped) = oneshot::channel();
        let running = tokio::spawn(server.serve(listener, async {
            let _ = stopped.await;
        }));
        Self {
            state,
            clock,
            address,
            dir,
            read: 0,
            kept: HashMap::new(),
            stop,
            running,
        }
    }

    async fn end(self) {
        drop(self.kept);
        let _ = self.stop.send(());
        within(self.running).await.unwrap();
    }

    fn headers(step: &Value) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let mut add = |name: &'static str, value: &str| {
            headers.append(name, value.parse().unwrap());
        };
        for pass in step["authorization"].as_array().into_iter().flatten() {
            add("authorization", pass.as_str().unwrap());
        }
        let person = &step["person"];
        for (name, field) in [
            ("x-uterm-principal", "subject"),
            ("x-uterm-role", "role"),
            ("x-uterm-tenant", "tenant"),
        ] {
            if let Some(value) = person[field].as_str() {
                add(name, value);
            }
        }
        for name in ["cookie", "x-api-key"] {
            if let Some(value) = step["others"][name].as_str() {
                add(name, value);
            }
        }
        headers
    }

    async fn ask(&self, step: &Value) -> Value {
        let text = |field: &str| step[field].as_str().unwrap().to_owned();
        let mut head = vec![
            format!("{} {} HTTP/1.1", text("method"), text("path")),
            format!("host: {}\r\nconnection: close", self.address),
        ];
        for (name, value) in &Self::headers(step) {
            head.push(format!("{name}: {}", value.to_str().unwrap()));
        }
        let body = &step["body"];
        let body = if body.is_null() {
            String::new()
        } else {
            head.push("content-type: application/json".to_owned());
            body.to_string()
        };
        head.push(format!("content-length: {}\r\n\r\n{body}", body.len()));
        let request = head.join("\r\n");
        let exchange = async {
            let mut stream = TcpStream::connect(&self.address).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            answer
        };
        let answer = within(exchange).await;
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        json!({"status": status, "body": body})
    }

    async fn open(&mut self, step: &Value) -> Value {
        let url = format!("ws://{}{}", self.address, step["path"].as_str().unwrap());
        let mut request = url.into_client_request().unwrap();
        request.headers_mut().extend(Self::headers(step));
        let mut socket = match Box::pin(within(tokio_tungstenite::connect_async(request))).await {
            Ok((socket, _)) => socket,
            Err(WsError::Http(answer)) => {
                return json!({"refused": answer.status().as_u16()});
            }
            Err(error) => panic!("{error}"),
        };
        let first = Self::next(&mut socket).await;
        let answer = match first {
            Err(close) => close,
            Ok(frame) => json!({"role": frame["role"]}),
        };
        if let Some(name) = step["keep"].as_str() {
            self.kept.insert(name.to_owned(), socket);
        } else {
            let _ = socket.close(None).await;
            let end = async { while let Some(Ok(_)) = socket.next().await {} };
            within(end).await;
        }
        // The server is done with it when it no longer looks at its key.
        let settled = async {
            while self.watched() != self.kept.len() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        within(settled).await;
        answer
    }

    fn watched(&self) -> usize {
        let gateways = self.state.gateways.as_ref();
        gateways.map_or(0, |gateways| gateways.watched())
    }

    /// The next control frame, or how the server closed.
    async fn next(socket: &mut Socket) -> Result<Value, Value> {
        let mut frames = FrameReader::new(1 << 20);
        loop {
            let text = match within(socket.next()).await.expect("a message").unwrap() {
                Message::Text(text) => text.to_string(),
                Message::Close(Some(close)) => {
                    let code = u16::from(close.code);
                    return Err(json!({"code": code, "reason": close.reason.as_str()}));
                }
                _ => continue,
            };
            let mut chunks = frames.read(&text).unwrap().into_iter();
            if let Some(Chunk::Control(frame)) = chunks.next() {
                return Ok(Value::Object(frame));
            }
        }
    }

    /// Sends a control frame and waits for the error that answers it.
    async fn say(&mut self, step: &Value) -> Value {
        let socket = self.kept.get_mut(step["socket"].as_str().unwrap());
        let socket = socket.unwrap();
        let said = encode_message(step["says"].as_object().unwrap());
        within(socket.send(Message::text(said))).await.unwrap();
        loop {
            let frame = Self::next(socket).await.unwrap();
            if frame["type"] == "error" {
                return frame;
            }
        }
    }

    /// What the server ends now, and how, in the order of its opening.
    async fn closed(&mut self, order: &[String]) -> Value {
        let Some(gateways) = self.state.gateways.clone() else {
            return json!([]);
        };
        within(gateways.recheck(&self.state, None)).await.unwrap();
        let mut closed = Vec::new();
        for name in order {
            if self.kept.len() == gateways.watched() {
                break;
            }
            let Some(socket) = self.kept.get_mut(name) else {
                continue;
            };
            let Some(close) = ended_socket(socket).await else {
                continue;
            };
            self.kept.remove(name);
            closed.push(json!({"socket": name, "code": close["code"], "reason": close["reason"]}));
        }
        Value::Array(closed)
    }

    /// The audit records since the last step.
    fn audited(&mut self) -> Value {
        let path = self.dir.path().join("audit.jsonl");
        let text = fs::read_to_string(path).unwrap_or_default();
        let records: Vec<Value> = text
            .lines()
            .skip(self.read)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        self.read += records.len();
        let shown = records.iter().map(|record| {
            json!({
                "action": record["action"],
                "session_id": record["session_id"],
                "principal": record["principal"],
                "tenant_id": record["tenant_id"],
                "session_tenant_id": record["session_tenant_id"],
                "detail": record["detail"],
            })
        });
        shown.collect()
    }
}

/// How the server closed `socket`, unless it goes on.
async fn ended_socket(socket: &mut Socket) -> Option<Value> {
    let end = async {
        loop {
            if let Err(close) = Server::next(socket).await {
                return close;
            }
        }
    };
    tokio::time::timeout(Duration::from_millis(500), end)
        .await
        .ok()
}

async fn replay(scenario: &Value) {
    let name = scenario["name"].as_str().unwrap();
    // The loop would come between the steps.
    let mut server = Server::start(scenario, Duration::from_secs(86_400)).await;
    let mut order = Vec::new();
    for step in scenario["steps"].as_array().unwrap() {
        let what = format!("{name}: {}", step["what"].as_str().unwrap());
        server.clock.set_wall(step["at"].as_f64().unwrap());
        if let Some(kept) = step["keep"].as_str() {
            order.push(kept.to_owned());
        }
        let answer = match step["method"].as_str() {
            Some("WS") => Box::pin(server.open(step)).await,
            Some(_) => server.ask(step).await,
            None if step.get("says").is_some() => server.say(step).await,
            None => Value::Null,
        };
        assert_eq!(answer, step["answer"], "{what}");
        assert_eq!(server.closed(&order).await, step["closed"], "{what}");
        let mut audit = step["audit"].clone();
        for record in audit.as_array_mut().unwrap() {
            // It is left out there where the reference says nothing of a session.
            let record = record.as_object_mut().unwrap();
            record.entry("session_tenant_id").or_insert(Value::Null);
        }
        assert_eq!(server.audited(), audit, "{what}");
    }
    server.end().await;
}

#[tokio::test]
async fn scenarios_golden() {
    let corpus = corpus();
    let scenarios = corpus["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), 12);
    for scenario in scenarios {
        Box::pin(replay(scenario)).await;
    }
}
