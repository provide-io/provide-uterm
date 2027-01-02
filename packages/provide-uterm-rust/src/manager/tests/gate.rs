// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use serde_json::json;

use super::*;
use crate::hub::{new_real_clock, ManualClock};
use crate::manager::{AgentSpawnPolicyGate, NoOpSpawnPolicyGate, WebhookSpawnPolicyGate};
use crate::serverauth::{build_webhook_signature, Egress, SystemResolver};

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

fn direct() -> Egress {
    Egress::direct(Arc::new(SystemResolver))
}

async fn allows(url: &str, secret: &str) -> bool {
    let config = json!({"k": "é<v>", "a": 1});
    let gate = WebhookSpawnPolicyGate::new(url, secret, TIMEOUT_S, direct()).unwrap();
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
    let yes = r#"{"allow": true}"#;
    let now = new_real_clock().wall().to_string();
    let signature = build_webhook_signature(secret, yes.as_bytes(), &now);
    let status = format!("200 OK\r\nX-Uterm-Timestamp: {now}\r\nX-Uterm-Signature: {signature}");
    let (url, requests) = webhook(answer(&status, yes));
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
    for response in [
        answer("403 Forbidden", r#"{"allow": true}"#),
        answer("201 Created", r#"{"allow": true}"#),
        answer("200 OK", r#"{"allow": false}"#),
        answer("200 OK", r#"{"allow": "true"}"#),
        answer("200 OK", "{}"),
        answer("200 OK", "[]"),
        answer("200 OK", "not json"),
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
    let gate = |url: &str, secret: &str, s| WebhookSpawnPolicyGate::new(url, secret, s, direct());
    let timeout = |s| gate("http://example.invalid", "", s).map(|g| g.timeout());
    assert_eq!(timeout(0.0).unwrap(), Duration::from_secs(2));
    assert_eq!(timeout(0.5).unwrap(), Duration::from_millis(500));
    assert!(timeout(f64::NAN).is_err() && timeout(f64::INFINITY).is_err());
    for url in ["", "://x", "relative", "ftp://x/y", "file:///etc/passwd"] {
        assert!(gate(url, "", 1.0).is_err(), "{url}");
    }
    let secret = "hunter2"; // pragma: allowlist secret
    let gate = gate("http://u:pw@h.invalid/t0ken", secret, 1.0).unwrap();
    let shown = format!("{gate:?}");
    assert!(!shown.contains(secret) && !shown.contains("pw") && !shown.contains("t0ken"));
}

/// The reference's rows. A `Location` leads to nobody who is asked.
#[cfg(unix)]
#[tokio::test]
async fn an_answer_allows_what_the_reference_lets_it() {
    for row in super::security::section("spawn_policy", 13) {
        let mut body = row["body"].as_str().unwrap().to_owned();
        let padded = usize::try_from(row["padded_to"].as_u64().unwrap()).unwrap();
        body.push_str(&" ".repeat(padded.saturating_sub(body.len())));
        let status = format!("{} -{}", row["status"], header_lines(&row));
        let (url, requests) = webhook(answer(&status, &body));
        assert_eq!(json!(allows(&url, "").await), row["allowed"], "{row:.200}");
        assert_eq!(json!(requests.iter().count()), row["requests"]);
    }
}

#[cfg(unix)]
fn header_lines(row: &serde_json::Value) -> String {
    let headers = row["headers"].as_object().unwrap().iter();
    let lines = headers.map(|(name, value)| format!("\r\n{name}: {}", value.as_str().unwrap()));
    lines.collect()
}

/// With a secret, an answer counts only if it is signed with it, and freshly.
#[cfg(unix)]
#[tokio::test]
async fn an_answer_is_signed_as_in_the_reference() {
    let section = super::security::document("spawn_policy_signed");
    let clock = Arc::new(ManualClock::new(section["now"].as_f64().unwrap()));
    clock.set_step(0.0);
    let secret = section["secret"].as_str().unwrap();
    let mut allowed = 0;
    for row in super::security::section("spawn_policy_signed", 5) {
        let body = row["body"].as_str().unwrap();
        let (url, _requests) = webhook(answer(&format!("200 OK{}", header_lines(&row)), body));
        let gate = WebhookSpawnPolicyGate::new(&url, secret, TIMEOUT_S, direct()).unwrap();
        let gate = gate.with_clock(clock.clone());
        let is_allowed = gate.intercept_spawn("a", "c", &Object::new()).await;
        assert_eq!(json!(is_allowed), row["allowed"], "{}", row["name"]);
        allowed += usize::from(is_allowed);
    }
    assert!(allowed > 0);
}

/// A refusal is identified by its event, without the URL or error text.
#[cfg(unix)]
#[tokio::test]
async fn a_metadata_service_is_not_asked() {
    use super::super::log::capture;
    capture::take();
    let url = "http://ops:hunter2@169.254.169.254/in?key=hunter2"; // pragma: allowlist secret
    assert!(!allows(url, "").await);
    let said = capture::take();
    assert!(said.contains("spawn_policy_webhook_failed"), "{said}");
    assert!(
        !said.contains("http") && !said.contains("hunter2") && !said.contains("169.254"),
        "{said}"
    );
}
