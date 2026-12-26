// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! PAM logins, from the socket `pam_uterm.so` writes to on.
//! Ports `server_pam_test.go` and
//! the reference's owner hook tests. Which login is which session is
//! tested next to the code.

#![cfg(test)]
#![cfg(unix)]

mod pam_kit;
mod server_support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse as _;
use axum::Router;
use pam_kit::{capture, login, service, until, Host, EVENTS};
use provide_uterm::server::{RegistryError, SessionRegistry as _};
use provide_uterm::serverauth::{build_webhook_signature, verify_webhook_signature};
use provide_uterm::serverconfig::{CaptureOwner, PamMode, Secret};
use serde_json::{json, Value};
use server_support::{config, token, within, TestServer};

const SECRET: &str = "owner-hook-secret-of-forty-characters-ok"; // pragma: allowlist secret

#[tokio::test]
async fn a_login_is_a_session_until_it_ends() {
    let host = Host::start(|config| {
        config.pam.auto_session_command = "/bin/zsh".to_owned();
    })
    .await;
    host.tell(login("open")).await;
    assert_eq!(
        host.session("pam-ada-3").await,
        json!({
            "display_name": "ada (/dev/pts/3)",
            "connector_type": "pty",
            "connector_config": {"command": "/bin/zsh", "username": "ada", "inject": false},
            "input_mode": "hijack",
            "auto_start": true,
            "ephemeral": false,
            "tags": ["pam", "notify", "ada"],
            "owner": null,
            "visibility": "operator",
        })
    );
    host.tell(login("close")).await;
    host.called("delete pam-ada-3").await;
    assert!(host.server.registry.definition("pam-ada-3").await.is_none());
    // Not an event, and not the end of the listener.
    host.tell(json!({"event": "weird", "username": "ada"}))
        .await;
    host.tell(json!([])).await;
    host.tell(login("open")).await;
    let calls = || host.server.registry.calls();
    until("another", || calls().len() == 3).await;
    let socket = host.path("pam.sock");
    host.server.stop().await;
    assert!(!Path::new(&socket).exists());
}

#[tokio::test]
async fn a_registry_that_fails_does_not_stop_the_listener() {
    let host = Host::start(|config| config.pam.auto_session_command = String::new()).await;
    let failure = RegistryError::Internal("broken".to_owned());
    host.server.registry.fail_next(failure.clone());
    host.tell(login("open")).await;
    host.called("create").await;
    assert!(host.server.registry.definition("pam-ada-3").await.is_none());
    host.server.registry.fail_next(failure);
    host.tell(login("close")).await;
    host.called("delete").await;
    let mut other = login("open");
    other["tty"] = "tty1".into();
    host.tell(other).await;
    let session = host.session("pam-ada-tty1").await;
    assert_eq!(session["connector_config"]["command"], "/bin/bash");
}

#[tokio::test]
async fn sessions_are_only_made_when_asked_for() {
    let host = Host::start(|config| config.pam.auto_session = false).await;
    host.tell(login("open")).await;
    // Only the close shows that the open is behind us.
    tokio::time::sleep(Duration::from_millis(100)).await;
    host.tell(login("close")).await;
    host.called("delete").await;
    assert_eq!(host.server.registry.calls(), ["delete pam-ada-3"]);
}

#[tokio::test]
async fn capture_sockets_are_confined_to_their_directory() {
    let host = Host::start(|config| {
        config.pam.mode = PamMode::Capture;
        config.pam.auto_session = false;
    })
    .await;
    let outside = tempfile::tempdir().unwrap();
    let elsewhere = outside.path().join("x.sock");
    std::os::unix::fs::symlink(&elsewhere, host.path("dangling.sock")).unwrap();
    std::fs::write(&elsewhere, "").unwrap();
    std::os::unix::fs::symlink(&elsewhere, host.path("link.sock")).unwrap();
    std::os::unix::fs::symlink(outside.path(), host.path("sub")).unwrap();
    let outside = [
        "/etc/evil.sock".to_owned(),
        "relative.sock".to_owned(),
        host.path("../x.sock"),
        host.path("link.sock"),
        host.path("sub/y.sock"),
        host.path("missing/y.sock"),
        String::new(),
    ];
    for (pid, socket) in outside.iter().enumerate() {
        host.tell(capture(pid.try_into().unwrap(), socket)).await;
    }
    host.tell(capture(77, &host.path("uterm-cap-77.sock")))
        .await;
    host.called("create").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let calls = host.server.registry.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let id = calls[0].strip_prefix("create ").unwrap();
    assert!(id.starts_with("pam-ada-capture-77-"), "{id}");
    let session = host.session(id).await;
    assert_eq!(session["connector_type"], "pty_capture");
    let socket = json!({"socket_path": host.path("uterm-cap-77.sock")});
    assert_eq!(session["connector_config"], socket);
    assert_eq!(session["display_name"], "ada (/dev/pts/3) [live]");
    assert_eq!(session["tags"], json!(["pam", "capture", "ada"]));
    assert_eq!(
        (&session["owner"], &session["input_mode"]),
        (&json!("ada"), &json!("hijack"))
    );

    // The close does not say the terminal, and finds the session all the same.
    let close = json!({"event": "close", "username": "ada", "pid": 77, "mode": "capture"});
    host.tell(close).await;
    host.called(&format!("delete {id}")).await;
}

/// An owner service that answers with `answer` and the nonce it was asked
/// with, signed with `secret`.
async fn owner_service(answer: Value, secret: &'static str) -> (String, Arc<Mutex<Vec<Value>>>) {
    owner_service_padded(answer, secret, 0).await
}

/// [`owner_service`], with blanks after the answer up to `length` bytes.
async fn owner_service_padded(
    answer: Value,
    secret: &'static str,
    length: usize,
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let asked: Arc<Mutex<Vec<Value>>> = Arc::default();
    let questions = Arc::clone(&asked);
    let answer = move |headers: HeaderMap, body: Bytes| async move {
        let header = |name: &str| headers.get(name).map(|value| value.to_str().unwrap());
        let timestamp = header("x-uterm-timestamp").unwrap();
        let now = timestamp.parse().unwrap();
        let signature = header("x-uterm-signature");
        assert!(verify_webhook_signature(
            SECRET,
            &body,
            signature,
            Some(timestamp),
            now
        ));
        let question: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(header("x-uterm-nonce"), question["nonce"].as_str());
        let mut answer = answer.clone();
        answer["nonce"] = question["nonce"].clone();
        questions.lock().unwrap().push(question);
        let mut answer = answer.to_string();
        answer.extend(std::iter::repeat_n(
            ' ',
            length.saturating_sub(answer.len()),
        ));
        let signature = build_webhook_signature(secret, answer.as_bytes(), timestamp);
        let headers = [
            ("x-uterm-signature", signature),
            ("x-uterm-timestamp", timestamp.to_owned()),
        ];
        (headers, answer).into_response()
    };
    (service(Router::new().fallback(answer)).await, asked)
}

async fn hooked(url: String) -> Host {
    Host::start(|config| {
        config.pam.mode = PamMode::Capture;
        config.pam.capture_owner = CaptureOwner::Hook;
        config.pam.capture_owner_hook_url = Some(url);
        config.pam.capture_owner_hook_secret = Some(Secret::new(SECRET.to_owned()));
        config.pam.capture_owner_hook_timeout_s = 5.0;
    })
    .await
}

#[tokio::test]
async fn a_service_may_say_whose_login_it_is() {
    let answer = json!({"owner": "ada@example.org", "visibility": "private"});
    // As long as an answer may be.
    let (url, asked) = owner_service_padded(answer, SECRET, 1024 * 1024).await;
    let host = hooked(url).await;
    host.tell(capture(77, &host.path("uterm-cap-77.sock")))
        .await;
    host.called("update").await;
    let calls = host.server.registry.calls();
    let id = calls[0].strip_prefix("create ").unwrap();
    until("the owner is set", || {
        host.server
            .server
            .state()
            .metrics
            .get("pam_capture_owner_hook_success_total")
            == 1
    })
    .await;
    let session = host.session(id).await;
    assert_eq!(session["owner"], "ada@example.org");
    assert_eq!(session["visibility"], "private");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["session_id"], id);
    assert_eq!(asked[0]["action"], "capture_owner");
    assert_eq!(asked[0]["adopted"], false);
    assert_eq!(asked[0]["login"]["username"], "ada");
}

#[tokio::test]
async fn an_owner_service_that_cannot_be_trusted_changes_nothing() {
    let refusing = Router::new().fallback(|| async { StatusCode::FORBIDDEN });
    let (forged, _) = owner_service(json!({"owner": "eve"}), "another").await;
    let (public, _) = owner_service(json!({"visibility": "public"}), SECRET).await;
    let (endless, _) =
        owner_service_padded(json!({"owner": "ada"}), SECRET, (1024 * 1024) + 1).await;
    for url in [
        service(refusing).await,
        forged,
        public,
        endless,
        // The cloud's metadata.
        "https://169.254.169.254/owner".to_owned(),
    ] {
        let host = hooked(url.clone()).await;
        host.tell(capture(77, &host.path("uterm-cap-77.sock")))
            .await;
        let metrics = &host.server.server.state().metrics;
        until(&url, || {
            metrics.get("pam_capture_owner_hook_failed_total") == 1
        })
        .await;
        let calls = host.server.registry.calls();
        assert_eq!(calls.len(), 1, "{url}: {calls:?}");
        let id = calls[0].strip_prefix("create ").unwrap();
        assert_eq!(host.session(id).await["owner"], Value::Null);
    }
}

#[tokio::test]
async fn a_socket_that_cannot_be_made_stops_nothing_else() {
    for socket in ["relative.sock", "/nonexistent-uterm-dir/pam.sock"] {
        let mut config = config();
        config.pam.notify_socket = Some(socket.to_owned());
        let server = TestServer::start(config).await;
        let body = login("open");
        let reply = server
            .send("POST", EVENTS, &server.tokens.admin, Some(&body))
            .await;
        assert_eq!(reply.status, 200);
        within(server.stop()).await;
    }
}

#[tokio::test]
async fn events_come_in_over_http_too() {
    let server = TestServer::start(config()).await;
    let relay = token("relay", "operator", json!({}));
    let body = login("open");
    let answer = json!({"ok": true, "session_id": "pam-ada-3", "action": "created"});
    // The second changes nothing.
    for _ in 0..2 {
        let reply = server.send("POST", EVENTS, &relay, Some(&body)).await;
        assert_eq!((reply.status, reply.json()), (200, answer.clone()));
    }
    let made = server.registry.definition("pam-ada-3").await.unwrap();
    assert_eq!(made.connector_type, "shell");
    assert_eq!(made.owner.as_deref(), Some("ada"));
    assert_eq!(made.tags, ["pam", "notify", "ada"]);
    assert!(!made.auto_start && !made.ephemeral);
    for _ in 0..2 {
        let reply = server
            .send("POST", EVENTS, &relay, Some(&login("close")))
            .await;
        assert_eq!(reply.json()["action"], "deleted");
    }
    assert!(server.registry.definition("pam-ada-3").await.is_none());

    let bearer = format!("Bearer {relay}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
    ];
    for (body, status, answer) in [
        ("", 400, json!({"error": "invalid_json"})),
        ("[]", 400, json!({"error": "invalid_json"})),
        ("{}", 422, json!({"error": "unknown_event", "event": ""})),
        (
            r#"{"event":5}"#,
            422,
            json!({"error": "unknown_event", "event": "5"}),
        ),
        (
            r#"{"event":"open"}"#,
            422,
            json!({"error": "missing_username"}),
        ),
        (
            r#"{"event":"open","username":""}"#,
            422,
            json!({"error": "missing_username"}),
        ),
    ] {
        let reply = server.raw("POST", EVENTS, &headers, body).await;
        assert_eq!((reply.status, reply.json()), (status, answer), "{body}");
    }
    // A name that makes no session id.
    let body = json!({"event": "open", "username": "../x y"});
    let reply = server.send("POST", EVENTS, &relay, Some(&body)).await;
    assert_eq!(reply.status, 422, "{}", reply.body);
}

#[tokio::test]
async fn only_operators_report_logins() {
    let server = TestServer::start(config()).await;
    let body = login("open");
    let reader = token("oper1", "operator", json!({"scope": "session.read"}));
    for (caller, status) in [
        ("", 401),
        (server_support::WORKER_TOKEN, 401),
        (server.tokens.viewer.as_str(), 403),
        (reader.as_str(), 403),
        (server.tokens.operator.as_str(), 200),
        (server.tokens.admin.as_str(), 200),
    ] {
        let reply = server.send("POST", EVENTS, caller, Some(&body)).await;
        assert_eq!(reply.status, status, "{caller}");
    }
}
