// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Input from outside is read or refused, never a panic: the surfaces whose
//! own suites hold no such property.

// Reason: helpers outside a #[test] function assert by panicking as well.
#![allow(clippy::unwrap_used)]

use std::future::ready;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::client::{BoxFuture, HttpRequest, HttpResponse, HttpTransport, TransportError};
use provide_uterm::gateway::{GatewayKeys, KeyFileError, HOST_KEY_FILE, PASS_KEY_FILE};
use provide_uterm::graphical::{Definition, Protocol};
use provide_uterm::hub::{
    snapshot_matches, BrowserConn, DefaultRulesOutputPolicyGate, Role, SocketError, TermHub,
    TermHubConfig, WorkerConn, WorkerSocket,
};
use provide_uterm::mcp::{Config, McpServer, Role as McpRole};
use provide_uterm::redaction::{default_rules, StreamRedactor};
use provide_uterm::tunnelclient::{resolve_ws_endpoint, Client, TunnelInfo};
use serde_json::{json, Map, Value};

fn json_text() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::vec((any::<String>(), inner), 0..4)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

struct Sink;

#[async_trait::async_trait]
impl WorkerSocket for Sink {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }
}

/// Answers every request with an empty object.
struct Empty;

impl HttpTransport for Empty {
    fn execute(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let body = b"{}".to_vec();
        Box::pin(ready(Ok(HttpResponse { status: 200, body })))
    }
}

async fn relay(frames: Vec<(&'static str, String, Value)>) -> usize {
    const KEPT: usize = 4;
    let hub = TermHub::new(TermHubConfig {
        output_policy_gate: Some(Arc::new(DefaultRulesOutputPolicyGate)),
        event_deque_maxlen: KEPT,
        ..TermHubConfig::default()
    })
    .unwrap();
    let worker = WorkerConn::new(Sink);
    hub.register_worker("w", &worker, false).await.unwrap();
    let viewer = BrowserConn::recipient(None);
    hub.register_browser("w", &viewer, Role::Viewer, false)
        .await
        .unwrap();
    for (kind, text, nested) in frames {
        let frame = Map::from_iter([
            ("type".to_owned(), kind.into()),
            ("data".to_owned(), text.clone().into()),
            ("screen".to_owned(), text.into()),
            ("raw_tail".to_owned(), nested.clone()),
            ("formatted".to_owned(), nested.clone()),
            ("prompt_detected".to_owned(), nested),
        ]);
        if kind == "snapshot" {
            let committed = hub.commit_snapshot_event("w", &frame, &worker).unwrap();
            hub.broadcast_snapshot("w", &committed, &worker)
                .await
                .unwrap();
        } else {
            hub.append_event("w", kind, frame.clone());
            hub.broadcast("w", &frame).await.unwrap();
        }
        let _ = snapshot_matches(Some(&frame), Some("sh"), None);
    }
    let recent = hub.get_recent_events("w", 500).len();
    assert!(recent <= KEPT);
    recent
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// The hub relays whatever a worker puts in its frames, and keeps no more
    /// of it than it was told to.
    #[test]
    fn worker_frames_are_relayed(
        frames in prop::collection::vec(
            (
                prop::sample::select(vec!["snapshot", "term", "analysis", "annotation", "http_req"]),
                any::<String>(),
                json_text(),
            ),
            0..8,
        ),
    ) {
        let sent = frames.len();
        prop_assert_eq!(block_on(relay(frames)), sent.min(4));
    }

    /// A peer of the MCP server that sends anything gets its answers, and the
    /// session ends with its input.
    #[test]
    fn rpc_bytes_never_hang_the_server(
        lines in prop::collection::vec(
            prop_oneof![
                prop::collection::vec(any::<u8>(), 0..80),
                json_text().prop_map(|v| v.to_string().into_bytes()),
                (json_text(), json_text()).prop_map(|(id, params)| {
                    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params})
                        .to_string()
                        .into_bytes()
                }),
            ],
            0..6,
        ),
    ) {
        let config = Config { default_role: McpRole::Admin, ..Config::new("http://server.test") };
        let server = McpServer::with_transport(&config, Empty).unwrap();
        let ended = block_on(async {
            let session = server.serve(Cursor::new(lines.join(&b'\n')), tokio::io::sink());
            tokio::time::timeout(Duration::from_secs(30), session).await
        });
        prop_assert!(ended.is_ok(), "the session outlived its input");
    }
}

proptest! {
    /// A graphical target is refused or within the limits, and its public copy
    /// names no secret.
    #[test]
    fn target_definitions_are_valid_or_refused(
        text in any::<String>(),
        id in "[a-z0-9 _-]{0,140}",
        protocol in prop_oneof![Just("rfb".to_owned()), Just("litevirt".to_owned()), any::<String>()],
        endpoint in prop::option::of(prop_oneof![any::<String>(), "[a-z]{1,8}:[0-9]{1,6}"]),
        config in json_text(),
        width in prop_oneof![any::<i64>(), 0..9000_i64],
    ) {
        for target_id in [text, id] {
            let mut target = Definition {
                target_id,
                protocol: protocol.clone(),
                endpoint: endpoint.clone(),
                secret: Some("hidden".to_owned()),
                ca_secret_ref: Some("hidden".to_owned()),
                config: config.as_object().cloned().unwrap_or_default(),
                width,
                ..Definition::default()
            };
            if target.validate().is_ok() {
                prop_assert!((1..=8192).contains(&target.width));
                prop_assert!(Protocol::parse(&target.protocol).is_some());
            }
            let wire = target.public_copy().to_wire();
            prop_assert!(!wire.contains_key("secret") && !wire.contains_key("ca_secret_ref"));
        }
    }

    /// A file holds a gateway's key or is refused, whatever is between the
    /// armour.
    #[test]
    fn gateway_keys_are_read_or_refused(text in any::<String>(), body in "[A-Za-z0-9+/=\\n]{0,300}") {
        let home = tempfile::tempdir().unwrap();
        GatewayKeys::create(home.path()).unwrap();
        let armoured = ["OPENSSH PRIVATE KEY", "RSA PRIVATE KEY", "PRIVATE KEY"]
            .map(|label| format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n"));
        for name in [HOST_KEY_FILE, PASS_KEY_FILE] {
            let file = home.path().join(name);
            let good = std::fs::read(&file).unwrap();
            for bad in armoured.iter().chain([&text]) {
                std::fs::write(&file, bad).unwrap();
                let read = GatewayKeys::load(home.path());
                let refused = matches!(read, Err(KeyFileError::Content { .. }));
                prop_assert!(refused);
            }
            std::fs::write(&file, good).unwrap();
        }
        prop_assert!(GatewayKeys::load(home.path()).is_ok());
    }

    /// A tunnel registration is read or refused, and what it says of the
    /// endpoint makes a client or an error.
    #[test]
    fn registrations_are_read_or_refused(
        bytes in prop::collection::vec(any::<u8>(), 0..200),
        answer in json_text(),
        endpoint in any::<String>(),
        token in any::<String>(),
    ) {
        let complete = json!({"tunnel_id": "t", "ws_endpoint": endpoint, "worker_token": token});
        for body in [bytes, answer.to_string().into_bytes(), complete.to_string().into_bytes()] {
            if let Some(info) = TunnelInfo::parse(&body) {
                let url = resolve_ws_endpoint("https://server.invalid", &info.ws_endpoint);
                let _ = Client::new(&url, &info.worker_token);
            }
        }
    }

    /// A secret is masked whatever came before it on the stream.
    #[test]
    fn no_prefix_hides_a_secret(text in any::<String>()) {
        const SECRET: &str = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
        let redactor = StreamRedactor::new(&default_rules()).unwrap();
        let redacted = redactor.redact(&format!("{text} {SECRET} "));
        prop_assert!(!redacted.contains(SECRET), "{}", redacted);
    }
}
