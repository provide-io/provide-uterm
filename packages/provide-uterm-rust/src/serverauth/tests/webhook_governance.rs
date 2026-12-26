// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The typing audit and the telemetry webhook, against a server in the test.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use super::super::*;
use super::{clock, found_at, loopback, serve, signed_text, KEY, NOW};
use crate::hub::{
    BehavioralAuditGate as _, BehavioralThresholds, ConnectionHeuristics, PolicyAction,
    PolicyContext, PolicyDecision, TelemetryEvent, TelemetrySink as _,
};
use crate::serverconfig::Secret;

/// Longest a delivery may take here.
const WAIT: Duration = Duration::from_secs(10);

/// What a server was sent: the body, and whether its signature is right.
type Sent = Arc<Mutex<Vec<(String, bool)>>>;

async fn service(status: u16, answer: &str) -> (String, Sent) {
    let sent = Sent::default();
    let (note, answer) = (Arc::clone(&sent), answer.to_owned());
    let url = serve(move |headers, body| {
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        let signature = header("x-uterm-signature");
        let good = verify_webhook_signature(KEY, body, signature, header("x-uterm-timestamp"), NOW);
        let body = String::from_utf8(body.to_vec()).unwrap();
        note.lock().unwrap().push((body, good));
        signed_text(status, &answer)
    })
    .await;
    (url, sent)
}

async fn audited(url: &str, fail_open: bool, egress: Egress) -> PolicyDecision {
    let secret = Some(Secret::from(KEY));
    let gate = WebhookBehavioralAuditGate::new(url, secret, fail_open, egress, clock());
    let heuristics = ConnectionHeuristics {
        cps: 40.0,
        jitter: 0.0,
        timestamp: 12.5,
    };
    let context = PolicyContext {
        worker_id: "w".to_owned(),
        client_id: "ann".to_owned(),
        metadata: object(json!({"principal": {"subject_id": "ann", "roles": ["admin"]}})).unwrap(),
        ..PolicyContext::default()
    };
    let thresholds = BehavioralThresholds {
        max_cps: Some(20.0),
        min_jitter: None,
    };
    let decided = gate.audit_connection(heuristics, &context, thresholds);
    decided.await.unwrap()
}

#[tokio::test]
async fn an_audit_is_signed_and_its_answer_counts() {
    let deny = json!({"action": "deny", "reason": "a robot"}).to_string();
    let (url, sent) = service(200, &deny).await;
    // It answered, so whether the gate fails open is no matter.
    let decision = audited(&url, true, loopback()).await;
    assert_eq!(decision.action, PolicyAction::Deny);
    assert_eq!(decision.reason.as_deref(), Some("a robot"));
    let question = concat!(
        r#"{"worker_id":"w","client_id":"ann","tenant_id":null,"session_tenant_id":null,"#,
        r#""heuristics":{"cps":40.0,"jitter":0.0,"timestamp":12.5},"#,
        r#""thresholds":{"max_cps":20.0,"min_jitter":null},"#,
        r#""metadata":{"principal":{"subject_id":"ann","roles":["admin"]}}}"#
    );
    assert_eq!(*sent.lock().unwrap(), [(question.to_owned(), true)]);
    let (url, _) = service(200, r#"{"action":"allow"}"#).await;
    let decision = audited(&url, false, loopback()).await;
    assert_eq!(decision.action, PolicyAction::Allow);
}

#[tokio::test]
async fn an_audit_without_an_answer_denies_unless_it_fails_open() {
    let allow = r#"{"action":"allow"}"#;
    let large = format!(r#"{{"action":"allow","x":"{}"}}"#, "x".repeat(2 << 20));
    for (status, answer) in [
        (500, allow),
        (204, ""),
        (302, allow),
        (200, "allow"),
        (200, r#"{"allow":true}"#),
        (200, r#"{"action":"perhaps"}"#),
        (200, large.as_str()),
    ] {
        let (url, _) = service(status, answer).await;
        for (fail_open, want) in [(false, PolicyAction::Deny), (true, PolicyAction::Allow)] {
            let decision = audited(&url, fail_open, loopback()).await;
            assert_eq!(decision.action, want, "{status} {fail_open}");
        }
    }
}

#[tokio::test]
async fn an_audit_goes_to_no_metadata_address() {
    let decision = audited("http://audit.example/", false, found_at("169.254.169.254")).await;
    assert_eq!(decision.action, PolicyAction::Deny);
}

fn event(worker_id: &str) -> TelemetryEvent {
    TelemetryEvent {
        event_type: "hijack.acquired".to_owned(),
        worker_id: worker_id.to_owned(),
        principal: Some("ann".to_owned()),
        role: Some(crate::hub::Role::Admin),
        metadata: object(json!({"lease_s": 60})).unwrap(),
        timestamp: 12.5,
    }
}

fn sink(url: &str, timeout_s: f64, egress: Egress) -> WebhookTelemetrySink {
    WebhookTelemetrySink::new(url, Some(Secret::from(KEY)), timeout_s, egress, clock())
}

#[tokio::test]
async fn events_are_signed_and_arrive_in_order() {
    crate::testlog::with_debug();
    let failures = || crate::testlog::logged("telemetry_webhook_failed").len();
    let before = failures();
    let (url, sent) = service(500, "it does not matter").await;
    let sink = sink(&url, 10.0, loopback());
    sink.drain().await; // Nothing to wait for.
    for id in ["a", "b", "c"] {
        sink.emit(event(id)).await.unwrap();
    }
    sink.emit(event(&"x".repeat(1 << 20))).await.unwrap();
    sink.drain().await;
    let sent = sent.lock().unwrap();
    let ids: Vec<Value> = sent
        .iter()
        .map(|(body, good)| {
            assert!(good);
            serde_json::from_str::<Value>(body).unwrap()["worker_id"].clone()
        })
        .collect();
    assert_eq!(ids, ["a", "b", "c"]);
    assert_eq!(
        sent[0].0,
        concat!(
            r#"{"event_type":"hijack.acquired","worker_id":"a","principal":"ann","#,
            r#""role":"admin","metadata":{"lease_s":60},"timestamp":12.5}"#
        )
    );
    // Too large is no failure of the service.
    assert!(failures() >= before + 3, "each is said, for who asks");
}

#[tokio::test]
async fn an_event_has_64_kilobytes() {
    let (url, sent) = service(200, "").await;
    let sink = sink(&url, 10.0, loopback());
    sink.emit(event("")).await.unwrap();
    sink.drain().await;
    let room = 64 * 1024 - sent.lock().unwrap()[0].0.len();
    for more in [room, room + 1] {
        sink.emit(event(&"x".repeat(more))).await.unwrap();
    }
    sink.drain().await;
    let sizes: Vec<_> = sent.lock().unwrap().iter().map(|one| one.0.len()).collect();
    assert_eq!(sizes[1..], [64 * 1024]);
}

#[tokio::test]
async fn neither_shows_its_key() {
    let sink = sink("http://fleet.example/", 2.0, loopback());
    assert_eq!(format!("{sink:?}"), "WebhookTelemetrySink { .. }");
    let (url, secret) = ("http://audit.example/", Some(Secret::from(KEY)));
    let gate = WebhookBehavioralAuditGate::new(url, secret, true, loopback(), clock());
    let shown = "WebhookBehavioralAuditGate { fail_open: true, .. }";
    assert_eq!(format!("{gate:?}"), shown);
}

#[tokio::test]
async fn a_service_that_never_answers_holds_nothing_up() {
    let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/", silent.local_addr().unwrap());
    let said = |text: &str| crate::testlog::logged(text).len();
    let (dropped, late) = (
        "telemetry_events_dropped reason=webhook_is_behind",
        "telemetry_webhook_drain_timed_out",
    );
    let before = (said(dropped), said(late));
    let sink = sink(&url, 2.0, loopback());
    // More than are ever kept.
    let reported = async {
        for _ in 0..5000 {
            sink.emit(event("w")).await.unwrap();
        }
    };
    tokio::time::timeout(WAIT, reported).await.unwrap();
    assert_eq!(said(dropped), before.0 + 1, "once, not for every event");
    tokio::time::timeout(WAIT, sink.drain()).await.unwrap();
    assert_eq!(said(late), before.1 + 1);
}

#[tokio::test]
async fn events_go_to_no_metadata_address() {
    let sink = sink("http://fleet.example/", 2.0, found_at("169.254.169.254"));
    sink.emit(event("w")).await.unwrap();
    // Refused at once: nothing is ever dialed there.
    tokio::time::timeout(WAIT, sink.drain()).await.unwrap();
}
