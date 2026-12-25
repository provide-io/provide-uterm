// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use hmac::{Hmac, Mac};
use serde_json::json;

use super::*;
use crate::manager::{AgentSpawnPolicyGate, NoOpSpawnPolicyGate, WebhookSpawnPolicyGate};

const TIMEOUT_S: f64 = 5.0;

/// Serves `response` to one connection and yields the request it got.
fn webhook(response: String) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/decision", listener.local_addr().unwrap());
    let (sender, requests) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        // Every body here ends the request with its closing brace.
        while !request.ends_with(b"}") {
            let read = stream.read(&mut buffer).unwrap();
            request.extend_from_slice(&buffer[..read]);
        }
        let _ = stream.write_all(response.as_bytes());
        let _ = sender.send(String::from_utf8(request).unwrap());
    });
    (url, requests)
}

fn answer(status: &str, body: &str) -> String {
    let length = body.len();
    format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}")
}

async fn allows(url: &str, secret: &str) -> bool {
    let config = json!({"k": "é<v>", "a": 1});
    let gate = WebhookSpawnPolicyGate::new(url, secret, TIMEOUT_S).unwrap();
    gate.intercept_spawn("agent_1", "c.yaml", config.as_object().unwrap())
        .await
}

#[tokio::test]
async fn without_a_gate_every_spawn_is_allowed() {
    let gate = NoOpSpawnPolicyGate;
    assert!(gate.intercept_spawn("a", "c", &Object::new()).await);
}

#[tokio::test]
async fn sends_a_signed_canonical_request() {
    let secret = "sec"; // pragma: allowlist secret
    let (url, requests) = webhook(answer("200 OK", r#"{"allow": true}"#));
    assert!(allows(&url, secret).await);
    let request = requests.recv().unwrap();
    let (head, body) = request.split_once("\r\n\r\n").unwrap();
    // As CPython's json.dumps(sort_keys=True, separators=(",", ":")).
    let expected =
        r#"{"agent_id":"agent_1","config_path":"c.yaml","raw_config":{"a":1,"k":"\u00e9<v>"}}"#;
    assert_eq!(body, expected);
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());
    let head = head.to_lowercase();
    assert!(
        head.contains(&format!("x-signature: sha256={signature}")),
        "{head}"
    );
}

#[tokio::test]
async fn anything_but_a_clear_yes_is_a_refusal() {
    let truncated = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"allow\": true}";
    let redirect = "HTTP/1.1 302 Found\r\nLocation: /yes\r\nContent-Length: 0\r\n\r\n";
    let huge = format!(r#"{{"allow": true, "pad": "{}"}}"#, "x".repeat(100_000));
    for response in [
        answer("403 Forbidden", r#"{"allow": true}"#),
        answer("201 Created", r#"{"allow": true}"#),
        answer("200 OK", r#"{"allow": false}"#),
        answer("200 OK", r#"{"allow": "true"}"#),
        answer("200 OK", "{}"),
        answer("200 OK", "[]"),
        answer("200 OK", "not json"),
        answer("200 OK", &huge),
        truncated.to_owned(),
        redirect.to_owned(),
    ] {
        let (url, _requests) = webhook(response.clone());
        assert!(!allows(&url, "").await, "{response:.80}");
    }
    let unused = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    assert!(
        !allows(&format!("http://{unused}"), "").await,
        "nobody listens"
    );
}

#[test]
fn a_gate_is_built_from_usable_settings_only() {
    let timeout =
        |s| WebhookSpawnPolicyGate::new("http://example.invalid", "", s).map(|g| g.timeout());
    assert_eq!(timeout(0.0).unwrap(), Duration::from_secs(2));
    assert_eq!(timeout(0.5).unwrap(), Duration::from_millis(500));
    assert!(timeout(f64::NAN).is_err() && timeout(f64::INFINITY).is_err());
    for url in ["", "://x", "relative", "ftp://x/y", "file:///etc/passwd"] {
        assert!(WebhookSpawnPolicyGate::new(url, "", 1.0).is_err(), "{url}");
    }
    let secret = "hunter2"; // pragma: allowlist secret
    let gate = WebhookSpawnPolicyGate::new("http://u:pw@h.invalid/t0ken", secret, 1.0).unwrap();
    let shown = format!("{gate:?}");
    assert!(!shown.contains(secret) && !shown.contains("pw") && !shown.contains("t0ken"));
}
