// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server as a peer sees it: JSON-RPC lines in, JSON-RPC lines out, with
//! a real HTTP server behind it. Includes the Go port's integration tests.

// Reason: helpers outside a #[test] function assert by panicking as well.
#![allow(clippy::unwrap_used, clippy::panic)]

mod mcp_support;

use std::time::Duration;

use mcp_support::Backend;
use provide_uterm::mcp::{
    Config, McpError, McpPrincipal, McpServer, Role, MAX_CONCURRENT_CALLS, MAX_MESSAGE_BYTES,
};
use serde_json::{json, Map, Value};
use tokio::io::{
    duplex, split, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf,
    WriteHalf,
};
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// Long enough that only a hang reaches it.
const DEADLINE: Duration = Duration::from_secs(20);
const TOKEN: &str = "tok-0123456789"; // pragma: allowlist secret

struct Peer {
    write: WriteHalf<DuplexStream>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    served: JoinHandle<Result<(), McpError>>,
    next_id: u64,
}

impl Peer {
    fn connect(config: &Config) -> Self {
        let (near, far) = duplex(64 * 1024);
        let (read, write) = split(far);
        let served = tokio::spawn(McpServer::new(config).unwrap().serve(read, write));
        let (read, write) = split(near);
        Self {
            write,
            lines: BufReader::new(read).lines(),
            served,
            next_id: 0,
        }
    }

    async fn open(config: &Config) -> Self {
        let mut peer = Self::connect(config);
        let params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"},
        });
        let hello = peer.request("initialize", params).await;
        assert_eq!(hello["result"]["serverInfo"]["name"], "uterm");
        assert!(hello["result"]["capabilities"]["tools"].is_object());
        peer.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        peer
    }

    async fn send(&mut self, message: &Value) {
        self.line(&message.to_string()).await;
    }

    async fn line(&mut self, line: &str) {
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.write.write_all(b"\n").await.unwrap();
    }

    async fn receive(&mut self) -> Value {
        let line = timeout(DEADLINE, self.lines.next_line()).await.unwrap();
        serde_json::from_str(&line.unwrap().unwrap()).unwrap()
    }

    async fn start(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        id
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.start(method, params).await;
        let answer = self.receive().await;
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let params = json!({"name": tool, "arguments": arguments});
        let mut answer = self.request("tools/call", params).await;
        answer["result"].take()
    }

    async fn close(mut self) -> Result<(), McpError> {
        self.write.shutdown().await.unwrap();
        timeout(DEADLINE, self.served).await.unwrap().unwrap()
    }
}

fn config(backend: &Backend, role: Role) -> Config {
    Config {
        default_role: role,
        ..Config::new(&backend.url)
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        other => panic!("not an object: {other}"),
    }
}

#[tokio::test]
async fn a_session_lists_and_calls_tools() {
    let backend = Backend::start().await;
    let mut peer = Peer::open(&config(&backend, Role::Admin)).await;
    let listed = peer.request("tools/list", json!({})).await;
    let tools = serde_json::to_value(McpServer::tools()).unwrap();
    assert_eq!(listed["result"]["tools"], tools);

    backend.answer(200, &json!({"status": "healthy"}));
    let health = peer.call("server_health", json!({})).await;
    let expected = json!({"success": true, "status": "healthy"});
    assert_eq!(health["structuredContent"], expected);
    assert_eq!(health["isError"], false);
    let text = health["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), expected);

    backend.answer(200, &json!([{"session_id": "s1"}]));
    let sessions = peer.call("session_list", json!({})).await;
    assert_eq!(sessions["structuredContent"]["data"][0]["session_id"], "s1");

    backend.take();
    let refused = peer
        .call(
            "session_create",
            json!({"connector_type": "ssh", "host": "127.0.0.1"}),
        )
        .await;
    assert_eq!(refused["structuredContent"]["error"], "invalid_host");
    let unknown = peer.call("session_delete", json!({})).await;
    assert_eq!(unknown["isError"], true);
    assert_eq!(
        unknown["content"][0]["text"],
        "Unknown tool: session_delete"
    );
    assert!(backend.take().is_empty());
    peer.close().await.unwrap();
}

/// The Go `TestIntegrationAuthorizationDenied`, `TestNewDefaultPrincipalFromHeaders`
/// and `TestConfigDefaultPrincipalOverride`.
#[tokio::test]
async fn the_caller_is_who_the_configuration_says() {
    let backend = Backend::start().await;
    backend.answer(200, &json!({}));
    let headers = |role: &str| vec![("X-Uterm-Role".to_owned(), role.to_owned())];
    let base = Config::new(&backend.url);
    assert_eq!(base.default_role, Role::Operator);
    for (config, denied) in [
        (base.clone(), Some(("local", json!(["operator"])))),
        (
            config(&backend, Role::Viewer),
            Some(("local", json!(["viewer"]))),
        ),
        (config(&backend, Role::Admin), None),
        (
            Config {
                headers: headers("viewer"),
                ..config(&backend, Role::Admin)
            },
            Some(("anonymous", json!(["viewer"]))),
        ),
        (
            Config {
                headers: headers("admin"),
                ..base.clone()
            },
            None,
        ),
        (
            Config {
                headers: headers("viewer"),
                default_principal: Some(McpPrincipal::new("svc", ["admin"])),
                ..base
            },
            None,
        ),
    ] {
        backend.take();
        let mut peer = Peer::open(&config).await;
        let result = peer
            .call("worker_disconnect", json!({"worker_id": "w1"}))
            .await;
        let expected = denied.map_or(json!({"success": true}), |(principal, roles)| {
            json!({
                "success": false,
                "error": "authorization_denied",
                "tool": "worker_disconnect",
                "required_role": "admin",
                "principal": principal,
                "principal_roles": roles,
            })
        });
        assert_eq!(result["structuredContent"], expected);
        assert_eq!(backend.take().is_empty(), expected["success"] == false);
        peer.close().await.unwrap();
    }
}

/// An authenticated identity names the caller but grants nothing.
#[tokio::test]
async fn an_identity_does_not_bring_a_role() {
    let backend = Backend::start().await;
    let server = McpServer::new(&config(&backend, Role::Viewer)).unwrap();
    let args = object(json!({"worker_id": "w1"}));
    let result = server.call(Some("alice"), "hijack_begin", args).await;
    let denial = result.structured_content.unwrap();
    assert_eq!(denial["principal"], "alice");
    assert_eq!(denial["error"], "authorization_denied");
    assert!(backend.take().is_empty());
}

#[tokio::test]
async fn the_token_is_sent_and_never_shown() {
    let backend = Backend::start().await;
    let config = Config {
        entity_prefix: "/agent".to_owned(),
        ..config(&backend, Role::Admin)
    }
    .bearer_token(TOKEN);
    let mut peer = Peer::open(&config).await;
    // The server echoes the request, and a screen shows the token.
    for status in [200, 401] {
        let echo = format!("Authorization: Bearer {TOKEN}");
        backend.answer(
            status,
            &json!({"detail": echo, "snapshot": {"screen": TOKEN}, TOKEN: 1}),
        );
        let args = json!({"worker_id": "w1", "hijack_id": "h1"});
        let result = peer.call("hijack_read", args).await;
        assert!(!result.to_string().contains(TOKEN), "{result}");
        assert_eq!(result["structuredContent"]["snapshot"]["screen"], "***");
        let seen = backend.take().remove(0);
        assert_eq!(seen.request["path"], "/agent/w1/hijack/h1/snapshot");
        assert!(seen
            .headers
            .contains(&format!("authorization: bearer {TOKEN}")));
    }
    let unknown = peer.call(TOKEN, json!({})).await;
    assert_eq!(unknown["content"][0]["text"], "Unknown tool: ***");
    let server = McpServer::new(&config).unwrap();
    assert!(!format!("{config:?} {server:?}").contains(TOKEN));
    peer.close().await.unwrap();
}

/// A credential in an argument is not repeated by the refusal.
#[tokio::test]
async fn a_refusal_does_not_repeat_the_argument() {
    let backend = Backend::start().await;
    let mut peer = Peer::open(&config(&backend, Role::Admin)).await;
    let args = json!({"connector_type": "ssh", "password": [TOKEN], "port": TOKEN});
    let result = peer.call("session_create", args).await;
    assert_eq!(result["isError"], true);
    assert!(!result.to_string().contains(TOKEN), "{result}");
    peer.close().await.unwrap();
}

#[tokio::test]
async fn no_redirect_leads_to_another_host() {
    let (backend, elsewhere) = (Backend::start().await, Backend::start().await);
    elsewhere.answer(200, &json!({"leaked": true}));
    backend.redirect(&format!("{}/api/sessions", elsewhere.url));
    let server = McpServer::new(&config(&backend, Role::Admin)).unwrap();
    for (tool, args) in [
        ("session_list", json!({})),
        ("fanout_group_create", json!({"session_ids": ["s1"]})),
    ] {
        let result = server.call(None, tool, object(args)).await;
        assert_eq!(result.structured_content.unwrap()["success"], false);
    }
    assert!(elsewhere.take().is_empty());
}

#[tokio::test]
async fn an_unreachable_server_is_a_result() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let server = McpServer::new(&Config::new(url)).unwrap();
    let result = server.call(None, "server_health", Map::new()).await;
    let body = result.structured_content.unwrap();
    assert_eq!(
        (body["success"].clone(), result.is_error),
        (json!(false), Some(false))
    );
    assert!(body["error"].is_string());
}

/// Calls run side by side up to a bound, and a cancelled one gives its place
/// back.
#[tokio::test]
async fn calls_are_bounded_and_can_be_cancelled() {
    let backend = Backend::start().await;
    let mut peer = Peer::open(&config(&backend, Role::Admin)).await;
    let params = json!({"name": "session_list", "arguments": {}});
    let mut ids = Vec::new();
    for _ in 0..MAX_CONCURRENT_CALLS {
        ids.push(peer.start("tools/call", params.clone()).await);
    }
    let refused = peer.request("tools/call", params.clone()).await;
    let text = refused["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.ends_with("more than 64 calls in progress"), "{text}");
    for id in ids {
        peer.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": id, "reason": "enough"},
        }))
        .await;
    }
    backend.answer(200, &json!([]));
    // A cancelled call may still be on its way out; it is never answered.
    timeout(DEADLINE, async {
        loop {
            let answer = peer.request("tools/call", params.clone()).await;
            if answer["result"]["isError"] == false {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    peer.close().await.unwrap();
}

#[tokio::test]
async fn malformed_messages_do_not_end_the_session() {
    let backend = Backend::start().await;
    backend.answer(200, &json!({"status": "healthy"}));
    let mut peer = Peer::open(&config(&backend, Role::Admin)).await;
    for line in [
        "not json".to_owned(),
        "[".repeat(100_000),
        "{\"jsonrpc\": \"2.0\", \"id\": 7, \"method\": \"tools/call\", \"params\": 1}".to_owned(),
        "{\"jsonrpc\": \"2.0\"}".to_owned(),
        "x".repeat(MAX_MESSAGE_BYTES + 1),
    ] {
        peer.line(&line).await;
    }
    peer.start("tools/call", json!({"name": "server_health"}))
        .await;
    // Refusals of the lines above may come first.
    let answer = loop {
        let answer = peer.receive().await;
        if answer.get("result").is_some() {
            break answer;
        }
        assert!(answer["error"]["code"].is_i64(), "{answer}");
    };
    assert_eq!(answer["result"]["structuredContent"]["status"], "healthy");
    peer.close().await.unwrap();
}

#[tokio::test]
async fn a_session_that_is_not_opened_ends_without_an_echo() {
    let backend = Backend::start().await;
    let config = config(&backend, Role::Admin);
    // Going away before saying anything is in order.
    Peer::connect(&config).close().await.unwrap();

    let mut peer = Peer::connect(&config);
    peer.send(&json!({"jsonrpc": "2.0", "method": TOKEN, "params": {"a": TOKEN}}))
        .await;
    peer.write.shutdown().await.unwrap();
    let ended = timeout(DEADLINE, peer.served).await.unwrap().unwrap();
    if let Err(error) = ended {
        assert!(!format!("{error} {error:?}").contains(TOKEN), "{error}");
    }
}

/// The Go `TestNewValidatesRole`, `TestNewWithClientOptions` and the flag
/// tests of `cmd/uterm-mcp` that concern the configuration.
#[test]
fn a_configuration_is_checked() {
    let config = Config::new("http://h")
        .header_line("Authorization: Bearer tok")
        .and_then(|config| config.header_line("X-Extra:v"))
        .and_then(|config| config.header_line(": novalue"))
        .unwrap();
    let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let expected = [pair("Authorization", "Bearer tok"), pair("X-Extra", "v")];
    assert_eq!(config.headers, expected);
    assert_eq!(config.entity_prefix, "/worker");
    McpServer::new(&config).unwrap();

    let malformed = Config::new("http://h").header_line(TOKEN).unwrap_err();
    assert!(!format!("{malformed} {malformed:?}").contains(TOKEN));
    for config in [
        Config::new(""),
        Config::new("ftp://h"),
        Config {
            entity_prefix: "/a/../b".to_owned(),
            ..Config::new("http://h")
        },
        Config {
            headers: vec![pair(TOKEN, "a\nb")],
            ..Config::new("http://h")
        },
        Config {
            headers: vec![pair("X", &format!("{TOKEN}\n"))],
            ..Config::new("http://h")
        },
    ] {
        let error = McpServer::new(&config).unwrap_err();
        assert!(matches!(error, McpError::Client(_)));
        assert!(
            !error.to_string().contains(&format!("{TOKEN}\n")),
            "{error}"
        );
    }
    let error = "root".parse::<Role>().unwrap_err();
    assert_eq!(
        error.to_string(),
        "unknown role \"root\": expected admin, operator or viewer"
    );
}
