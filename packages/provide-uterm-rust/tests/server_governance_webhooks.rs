// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `governance.behavioral_audit_url` and `governance.telemetry_webhook_url`
//! on a whole server.

#![cfg(test)]

mod server_admin_kit;
mod server_support;
mod server_ws_kit;

use provide_uterm::serverauth::verify_webhook_signature;
use provide_uterm::serverconfig::Secret;
use serde_json::{json, Value};
use server_admin_kit::{signed_by, status, Received, Receiver};
use server_support::{golden, token};
use server_ws_kit::{browser, hub, worker, Setup};

const SECRET: &str = "sesame"; // pragma: allowlist secret

fn is_signed(received: &Received, now: f64) -> bool {
    verify_webhook_signature(
        SECRET,
        received.body.as_bytes(),
        received.header("x-uterm-signature"),
        received.header("x-uterm-timestamp"),
        now,
    )
}

#[tokio::test]
async fn a_browser_that_types_like_a_machine_is_disconnected() {
    let mut service = Receiver::start(|_| {
        let answer = json!({"action": "deny", "reason": "a robot"});
        signed_by(SECRET, 200, answer.to_string())
    })
    .await;
    let url = service.url("/audit");
    let setup = Setup::new().config(|config| {
        config.governance.behavioral_audit_url = Some(url);
        config.governance.behavioral_audit_secret = Some(Secret::from(SECRET));
        config.governance.behavioral_audit_interval_s = 1.0;
        config.governance.behavioral_max_cps = Some(20.0);
    });
    let server = setup.start().await;
    let _worker = worker(&server, "s").await;
    let (mut browser, _) = browser(&server, "s", &server.tokens.admin).await;
    let end = browser.end().await;
    assert_eq!(end, Some((1008, "a robot".to_owned())));
    let asked = service.next().await;
    assert!(is_signed(&asked, hub(&server).clock().wall()));
    let asked = asked.json();
    assert_eq!(
        (&asked["worker_id"], &asked["client_id"]),
        (&json!("s"), &json!("admin1"))
    );
    let thresholds = json!({"max_cps": 20.0, "min_jitter": null});
    assert_eq!(asked["thresholds"], thresholds);
    server.stop().await;
}

/// A reason that is too long for a close frame is cut between two characters:
/// a frame that is too long is not sent, and the browser stays.
#[tokio::test]
async fn a_denied_browser_is_told_why_as_in_the_reference() {
    let corpus = golden("router_behavioral");
    let rows = corpus["denials"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    for row in rows {
        let answer = json!({"action": "deny", "reason": row["reason"]}).to_string();
        let service = Receiver::start(move |_| signed_by(SECRET, 200, answer.clone())).await;
        let url = service.url("/audit");
        let setup = Setup::new().config(|config| {
            config.governance.behavioral_audit_url = Some(url);
            config.governance.behavioral_audit_secret = Some(Secret::from(SECRET));
        });
        let server = setup.start().await;
        let (mut browser, _) = browser(&server, "s", &server.tokens.admin).await;
        hub(&server).audit_all_browsers().await;
        let (code, reason) = browser.end().await.unwrap();
        assert_eq!(json!({"code": code, "reason": reason}), row["close"]);
        server.stop().await;
    }
}

/// The caller is named by the subject alone: what else its token says stays
/// here.
#[tokio::test]
async fn who_is_refused_is_reported_as_in_the_reference() {
    let corpus = golden("reports")["denied_telemetry"].clone();
    let mut service = Receiver::start(|_| status(204)).await;
    let url = service.url("/ingest");
    let setup = Setup::new().config(|config| {
        config.governance.telemetry_webhook_url = Some(url);
    });
    let server = setup.start().await;
    let caller = &corpus["principal"];
    let tenant = caller["tenant_id"].as_str().unwrap();
    server.add_session_of(tenant, "private", Some("carol"), "private");
    let mut claims = caller["claims"].clone();
    claims["scope"] = json!("session.read");
    claims["tenant_id"] = caller["tenant_id"].clone();
    let caller = token(caller["subject_id"].as_str().unwrap(), "viewer", claims);
    let cases = corpus["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 5);
    for case in cases {
        // The reference asks the check alone, which takes any hijack id.
        let path = case["path"].as_str().unwrap();
        let path = &path.replace("/h1/", &format!("/{}/", "1".repeat(32)));
        let is_read = path.ends_with("snapshot");
        let (method, body) = if is_read {
            ("GET", None)
        } else {
            ("POST", Some(json!({})))
        };
        let reply = server.send(method, path, &caller, body.as_ref()).await;
        assert_eq!(json!(reply.status), case["status"], "{path}");
        let mut event = service.next().await.json();
        let at = event.as_object_mut().unwrap().remove("timestamp");
        assert!(at.is_some_and(|at| at.is_f64()));
        assert_eq!(event, case["event"], "{path}");
    }
    server.stop().await;
}

#[tokio::test]
async fn only_a_gate_that_fails_open_survives_its_service() {
    let service = Receiver::start(|_| status(500)).await;
    for fail_open in [false, true] {
        let url = service.url("/audit");
        let setup = Setup::new().config(|config| {
            config.governance.behavioral_audit_url = Some(url);
            config.governance.behavioral_fail_open = fail_open;
        });
        let server = setup.start().await;
        let _worker = worker(&server, "s").await;
        let (mut browser, _) = browser(&server, "s", &server.tokens.admin).await;
        hub(&server).audit_all_browsers().await;
        if fail_open {
            browser.heard().await;
        } else {
            let end = browser.end().await;
            assert_eq!(end, Some((1008, "Behavioral anomaly".to_owned())));
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn what_happens_is_reported_up_to_the_end() {
    let mut service = Receiver::start(|_| status(204)).await;
    let url = service.url("/ingest");
    let setup = Setup::new().config(|config| {
        config.governance.telemetry_webhook_url = Some(url);
        config.governance.telemetry_webhook_secret = Some(Secret::from(SECRET));
    });
    let server = setup.start().await;
    let clock = std::sync::Arc::clone(hub(&server).clock());
    let worker = worker(&server, "s").await;
    let (browser, _) = browser(&server, "s", &server.tokens.admin).await;
    let mode = json!({"input_mode": "hijack"});
    let admin = server.tokens.admin.clone();
    let reply = server.send("POST", "/worker/s/input_mode", &admin, Some(&mode));
    assert_eq!(reply.await.status, 200);
    let taken = json!({"owner": "robot", "lease_s": 60});
    let reply = server.send("POST", "/worker/s/hijack/acquire", &admin, Some(&taken));
    assert_eq!(reply.await.status, 200);
    // The server ends the browser's connection, and says so before it is gone.
    let closing = tokio::spawn(browser.close());
    server.stop().await;
    closing.await.unwrap();
    drop(worker);

    let mut kinds = Vec::new();
    while !kinds.contains(&json!("session.disconnected")) {
        let event = service.next().await;
        assert_eq!(event.method, "POST");
        assert!(is_signed(&event, clock.wall()));
        let event: Value = event.json();
        assert_eq!(event["worker_id"], "s", "{event}");
        kinds.push(event["event_type"].clone());
    }
    for kind in ["session.registered", "hijack.acquired"] {
        assert!(kinds.contains(&json!(kind)), "{kind}: {kinds:?}");
    }
}
