// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the suites over sockets do not tell apart: a request says too little
//! about why it was refused, or it takes a panic or a full table to see it.

use std::sync::Arc;

use axum::response::IntoResponse as _;
use http_body_util::BodyExt as _;
use serde_json::{json, Value};

use super::super::body::Fields;
use super::super::frames::{build, safe_float, WorkerFrame};
use super::super::hijack::{expiry, limit};
use super::super::keepalive::Activity;
use super::super::served::Served;
use super::super::socket::Registered;
use super::super::{sweeps, Ending};
use super::{fixture, object, Fixture, Socket};
use crate::hub::{HijackSession, HubError, WorkerConn};
use crate::server::{ApiError, HijackPath, SessionRegistry as _};
use crate::serverconfig::{ConfigValue, ConnectorTypes, SessionDefinition};

fn plain() -> Fixture {
    fixture(|_| {}, |_| {}, |builder| builder)
}

/// The type and the message of everything a refusal finds wrong.
async fn faults(refused: ApiError) -> Vec<(String, String)> {
    let body = refused.into_response().into_body();
    let body = body.collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let faults = body["detail"].as_array().unwrap().iter();
    faults
        .map(|fault| (text(&fault["type"]), text(&fault["msg"])))
        .collect()
}

/// Pydantic's lax mode.
#[tokio::test]
async fn an_integer_field_takes_what_reads_as_one() {
    let valid = "Input should be a valid integer";
    for (value, want) in [
        (json!(7), Ok(7)),
        (json!(1), Ok(1)),
        (json!(true), Ok(1)),
        (json!(" 5 "), Ok(5)),
        (json!(3.0), Ok(3)),
        (
            json!(1.5),
            Err((
                "int_from_float",
                format!("{valid}, got a number with a fractional part"),
            )),
        ),
        (
            json!("x"),
            Err((
                "int_parsing",
                format!("{valid}, unable to parse string as an integer"),
            )),
        ),
        (json!([1]), Err(("int_type", valid.to_owned()))),
        (json!(1e30), Err(("less_than_equal", at("less", 7)))),
        (json!(8), Err(("less_than_equal", at("less", 7)))),
        (json!(0), Err(("greater_than_equal", at("greater", 1)))),
    ] {
        let mut fields = Fields::new(object(json!({"n": value})));
        let read = fields.int("n", 4, 1, 7);
        match want {
            Ok(want) => {
                assert!(fields.check().is_ok(), "{value}");
                assert_eq!(read, want, "{value}");
            }
            Err((kind, message)) => {
                let found = faults(fields.check().unwrap_err()).await;
                assert_eq!(found, [(kind.to_owned(), message)], "{value}");
                assert_eq!(read, 4, "{value}");
            }
        }
    }
}

fn at(than: &str, bound: i64) -> String {
    format!("Input should be {than} than or equal to {bound}")
}

#[tokio::test]
async fn a_text_field_says_what_is_wrong_with_it() {
    let read = |value: Value| {
        let mut fields = Fields::new(object(json!({"t": value})));
        (fields.required_text("t", 2), fields.check().err())
    };
    let (text, refused) = read(json!("\u{e9}\u{e9}"));
    assert_eq!((text.as_str(), refused.is_none()), ("\u{e9}\u{e9}", true));
    for (value, kind, message) in [
        (
            json!("abc"),
            "string_too_long",
            "String should have at most 2 characters",
        ),
        (json!(1), "string_type", "Input should be a valid string"),
    ] {
        let found = faults(read(value).1.unwrap()).await;
        assert_eq!(found, [(kind.to_owned(), message.to_owned())]);
    }
}

/// A flag is a number to Python, and a counter may be of either sign.
#[test]
fn flags_and_counters_of_a_snapshot_are_read() {
    let sent = json!({
        "type": "snapshot", "ts": true, "cursor": {"x": true, "y": "2"},
        "chunks_read": -1, "bytes_read": u64::MAX,
    });
    let Ok(Some(WorkerFrame::Snapshot(frame))) = build(object(sent), 9.0, false) else {
        panic!("no snapshot");
    };
    assert_eq!(frame["ts"], json!(1.0));
    assert_eq!(frame["cursor"], json!({"x": 1, "y": 2}));
    assert_eq!(frame["chunks_read"], json!(-1));
    assert_eq!(frame["bytes_read"], json!(u64::MAX));
}

#[tokio::test]
async fn acquiring_and_sending_have_limits_of_their_own() {
    let fixture = fixture(
        |_| {},
        |hub| {
            hub.rest_acquire_rate_limit_per_sec = 1.0;
            hub.rest_send_rate_limit_per_sec = 3.0;
        },
        |builder| builder,
    );
    let mut passed = Vec::new();
    for kind in ["rest_acquire", "rest_send"] {
        let mut count = 0;
        while count < 9 && limit(&fixture.state, &None, "w", kind).await.is_ok() {
            count += 1;
        }
        passed.push(count);
    }
    assert_eq!(passed, [1, 3]);
}

#[test]
fn an_expiry_is_told_as_a_unix_time() {
    let fixture = plain();
    fixture.clock.set_monotonic(100.0);
    let path = HijackPath {
        worker_id: "w".to_owned(),
        hijack_id: "h".to_owned(),
    };
    let lease = HijackSession {
        hijack_id: "h".to_owned(),
        owner: "o".to_owned(),
        lease_expires_at: 130.0,
        acquired_at: 100.0,
        last_heartbeat: 100.0,
        acquired_by: None,
    };
    let at = expiry(&fixture.state, &path, &lease);
    assert!((at - 1_000_030.0).abs() < 1e-6, "{at}");
}

#[test]
fn a_peer_is_idle_since_it_was_last_heard() {
    let clock = plain().clock;
    clock.set_monotonic(100.0);
    let peer = Activity::new(clock.clone());
    clock.set_monotonic(105.0);
    assert!((peer.idle_s() - 5.0).abs() < 1e-9);
    peer.touch();
    assert!(peer.idle_s().abs() < 1e-9);
}

#[test]
fn a_browser_without_a_role_is_told_so() {
    let refused = Ending::refused(&HubError::BrowserRoleResolution("no".to_owned()));
    let want = Ending::new(1008, "browser role resolution failed");
    assert_eq!(refused, want);
}

/// Those of workers that are gone make room, and only once it is short.
#[test]
fn marks_of_vanished_workers_are_dropped_when_there_are_many() {
    let hub = plain().state.hub.clone();
    let served = Served::default();
    for worker in 0..1024 {
        served.note(&hub, &format!("w{worker}"), "h", 1);
    }
    assert_eq!(served.last("w0", "h"), 1);
    // One that has a mark takes no room.
    served.note(&hub, "w0", "h", 2);
    assert_eq!((served.last("w0", "h"), served.last("w1", "h")), (2, 1));
    served.note(&hub, "new", "h", 3);
    let left = ["w0", "w1", "new"].map(|worker| served.last(worker, "h"));
    assert_eq!(left, [0, 0, 3]);
}

/// A panic must not leave a worker registered that nobody serves, and one that
/// has left does not leave again.
#[tokio::test]
async fn a_worker_that_is_dropped_leaves() {
    for left in [false, true] {
        let hub = plain().state.hub.clone();
        let conn = WorkerConn::new(Socket(Arc::default()));
        hub.register_worker("w", &conn, false).await.unwrap();
        drop(Registered {
            hub: hub.clone(),
            worker_id: "w".to_owned(),
            conn,
            left,
        });
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.has_worker_socket("w"), left);
    }
}

#[tokio::test]
async fn sessions_that_stopped_long_ago_are_removed() {
    for (retention_s, left) in [(0, [true, true]), (60, [false, true])] {
        let keep = |config: &mut crate::serverconfig::UtermServerConfig| {
            config.session_retention_s = retention_s;
        };
        let fixture = fixture(keep, |_| {}, |builder| builder);
        for (id, ago) in [("old", 60.0), ("new", 59.0)] {
            let document = json!({"session_id": id, "connector_type": "shell"});
            let known = ConnectorTypes::default();
            let session = SessionDefinition::from_value(&ConfigValue::from(&document), &known);
            fixture.registry.insert(session.unwrap());
            fixture.registry.set_stopped_at(id, 1_000_000.0 - ago);
        }
        sweeps::expired_sessions(fixture.state.clone()).await;
        let mut found = Vec::new();
        for id in ["old", "new"] {
            found.push(fixture.registry.definition(id).await.is_some());
        }
        assert_eq!(found, left, "{retention_s}");
    }
}

/// The reference's corpus of what is a time.
#[test]
fn a_time_is_a_finite_number() {
    let corpus: Value = serde_json::from_str(include_str!(
        "../../../../provide-uterm-ts/testdata/safefloat_golden.json"
    ))
    .unwrap();
    let values = corpus["values"].as_array().unwrap();
    assert_eq!(values.len(), 23);
    let default = corpus["default"].as_f64().unwrap();
    for case in values {
        let read = safe_float(Some(&case["value"]), default);
        assert_eq!(case["result"], json!(read), "{case}");
    }
    for key in ["zero_default", "negative_default"] {
        let default = corpus[key].as_f64().unwrap();
        assert_eq!(json!(safe_float(None, default)), corpus[key], "{key}");
    }
}

/// Only what would be sent on can be spoilt by half of a character.
#[test]
fn half_a_character_spoils_what_viewers_are_sent() {
    for (kind, spoilt) in [
        ("snapshot", true),
        ("analysis", true),
        ("status", true),
        ("other", false),
    ] {
        let sent = || object(json!({ "type": kind }));
        assert_eq!(build(sent(), 9.0, true).is_err(), spoilt, "{kind}");
        assert!(build(sent(), 9.0, false).is_ok(), "{kind}");
    }
}
