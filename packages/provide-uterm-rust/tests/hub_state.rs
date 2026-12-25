// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Worker state, registry and hub settings, against the `CPython` corpora.

#![cfg(test)]
#![allow(clippy::float_cmp)] // manual clock values are exact

mod hub_kit;

use std::str::FromStr as _;
use std::sync::Arc;

use hub_kit::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::*;
use serde_json::{json, Value};

fn lease_of(case: &Value, owner: bool) -> HijackLease {
    HijackLease {
        ws: owner.then(|| browser().0),
        ws_expires_at: case
            .get("ws_expires_at")
            .or(case.get("owner_expires_at"))
            .and_then(Value::as_f64),
        session: case["session_expires_at"]
            .as_f64()
            .map(|at| session("h1", at)),
    }
}

#[test]
fn lease_golden() {
    let golden = golden("hub_models");
    for case in cases(&golden, "leases") {
        let name = case["name"].as_str().unwrap();
        let mut lease = lease_of(case, case["ws_present"].as_bool().unwrap());
        assert_eq!(lease.is_idle(), case["is_idle"], "{name}");
        assert_eq!(
            lease.is_dashboard_active(NOW),
            case["is_dashboard_active"],
            "{name}"
        );
        assert_eq!(lease.is_rest_active(NOW), case["is_rest_active"], "{name}");
        assert_eq!(lease.is_active(NOW), case["is_active"], "{name}");
        let expired = lease.expire(NOW);
        assert_eq!(
            json!([expired.0, expired.1]),
            json!([case["rest_expired"], case["dash_expired"]]),
            "{name}"
        );
        assert_eq!(lease.ws.is_some(), !case["ws_after"].is_null(), "{name}");
        assert_eq!(
            lease.ws_expires_at,
            case["ws_expires_at_after"].as_f64(),
            "{name}"
        );
        assert_eq!(
            lease.session.is_some(),
            !case["session_after"].is_null(),
            "{name}"
        );
        assert_eq!(lease.is_idle(), case["is_idle_after"], "{name}");
    }
}

#[test]
fn state_golden() {
    let golden = golden("hub_models");
    let want = &golden["state"]["defaults"];
    let st = WorkerTermState::new(NOW);
    assert!(st.worker_ws.is_none() && st.browsers.is_empty() && st.hijack_owner.is_none());
    assert!(st.hijack_owner_expires_at.is_none() && st.hijack_session.is_none());
    assert!(st.last_snapshot.is_none() && st.events.is_empty() && st.graphical_session.is_none());
    assert_eq!(st.input_mode.as_str(), want["input_mode"]);
    assert_eq!((st.event_seq, st.min_event_seq), (0, 0));
    assert_eq!((st.protocol_version, st.is_tunnel_worker), (None, false));
    assert_eq!(st.last_activity_at, NOW);
    assert_eq!(kit().hub.config().event_deque_maxlen, want["events_maxlen"]);
    for role in golden["state"]["valid_roles"].as_array().unwrap() {
        assert_eq!(
            Role::from_str(role.as_str().unwrap()).unwrap().as_str(),
            role
        );
    }
    assert!(Role::from_str("root").is_err());

    // The lease is a copy until it is applied.
    let mut st = WorkerTermState::new(NOW);
    let before = st.ownership_generation;
    let mut lease = st.lease();
    lease.ws = Some(browser().0);
    lease.ws_expires_at = Some(1020.0);
    assert!(st.hijack_owner.is_none());
    st.apply_lease(lease.clone());
    assert_eq!(st.lease(), lease);
    assert_ne!(st.ownership_generation, before);
}

#[test]
fn event_ring_golden() {
    let golden = &golden("hub_models")["events"];
    let kit = kit();
    kit.hub.get_or_create("w");
    for _ in 0..2002 {
        kit.hub.append_event("w", "x", Event::new());
    }
    let st = kit.state("w");
    let seq = |e: Option<&Arc<Event>>| e.unwrap()["seq"].clone();
    assert_eq!(st.events.len(), golden["len_after_overflow"]);
    assert_eq!(seq(st.events.front()), golden["first_seq"]);
    assert_eq!(seq(st.events.back()), golden["last_seq"]);
    assert_eq!(st.min_event_seq, 3);
}

#[test]
fn hijack_predicates_golden() {
    let golden = golden("hub_store");
    for case in cases(&golden, "hijack") {
        let name = case["name"].as_str().unwrap();
        let mut st = WorkerTermState::new(NOW);
        st.apply_lease(lease_of(case, case["has_owner"].as_bool().unwrap()));
        assert_eq!(
            st.has_valid_rest_lease(NOW),
            case["has_valid_rest_lease"],
            "{name}"
        );
        assert_eq!(
            st.is_dashboard_hijack_active(NOW),
            case["is_dashboard_hijack_active"],
            "{name}"
        );
        assert_eq!(st.is_hijacked(NOW), case["is_hijacked"], "{name}");
        assert_eq!(
            st.lease().is_dashboard_active(NOW),
            case["lease_view_is_dashboard_active"],
            "{name}"
        );
    }
}

#[tokio::test]
async fn line_buffer_golden() {
    let golden = golden("hub_store");
    // The hub's smallest cap is 100, the corpus was made with 16.
    let pad = "x".repeat(100 - 16);
    let hub = kit_with(|c| {
        c.max_input_chars = 100;
        c.max_buffer_chars = 0;
    });
    assert_eq!(hub.hub.config().max_buffer_chars, 100);
    for case in cases(&golden, "buffers") {
        let name = case["name"].as_str().unwrap();
        let (ws, _) = hub.browser("w", Role::Admin).await;
        let prior = format!("{pad}{}", case["prior"].as_str().unwrap());
        assert_eq!(hub.hub.buffer_and_get_command(&ws, &prior), None);
        let command = hub
            .hub
            .buffer_and_get_command(&ws, case["data"].as_str().unwrap());
        let expected = case["command"].as_str().map(|c| format!("{pad}{c}"));
        assert_eq!(command, expected, "{name}");
        let kept = case["buffered_after"]
            .as_str()
            .map_or(String::new(), |b| format!("{pad}{b}"));
        // A buffer at the cap has no room for the newline.
        let left = hub.hub.buffer_and_get_command(&ws, "\n");
        assert_eq!(
            left,
            (kept.len() < 100).then(|| format!("{kept}\n")),
            "{name}"
        );
    }
    let ((a, _), (b, _)) = (
        hub.browser("w", Role::Admin).await,
        hub.browser("w", Role::Admin).await,
    );
    assert_eq!(hub.hub.buffer_and_get_command(&a, "one"), None);
    assert_eq!(
        hub.hub.buffer_and_get_command(&b, "two\n").as_deref(),
        Some("two\n")
    );
    assert_eq!(
        hub.hub.buffer_and_get_command(&a, "\n").as_deref(),
        Some("one\n")
    );
    assert_eq!(hub.hub.buffer_and_get_command(&browser().0, "x\n"), None);
}

#[test]
fn clamps_golden() {
    for case in cases(&golden("hub_store"), "clamps") {
        assert_eq!(
            clamp_lease(case["lease_s"].as_i64().unwrap()),
            case["clamped"]
        );
    }
    assert_eq!((clamp_lease(i64::MIN), clamp_lease(i64::MAX)), (1, 14_400));
    for case in cases(&golden("hub_lease"), "clamps") {
        let requested = case["requested"].as_i64().unwrap();
        let hub = kit_with(|c| c.dashboard_hijack_lease_s = requested).hub;
        assert_eq!(hub.dashboard_hijack_lease_s(), case["clamped"]);
        hub.set_dashboard_hijack_lease_s(45);
        hub.set_dashboard_hijack_lease_s(requested);
        assert_eq!(hub.dashboard_hijack_lease_s(), case["via_setter"]);
    }
}

#[test]
fn input_rights_golden() {
    let golden = golden("hub_presence");
    for case in cases(&golden, "input") {
        let (ws, _) = browser();
        let mut st = WorkerTermState::new(NOW);
        st.input_mode = parse_input_mode(case["input_mode"].as_str().unwrap()).unwrap();
        if let Some(role) = case["role"].as_str() {
            st.browsers
                .insert(ws.clone(), Role::from_str(role).unwrap());
        }
        let owner = if case["is_owner"] == true {
            ws.clone()
        } else {
            browser().0
        };
        st.hijack_owner = Some(owner);
        st.hijack_owner_expires_at = Some(NOW + 10.0);
        assert_eq!(
            st.can_send_input(&ws, NOW),
            case["allowed"],
            "{}",
            case["name"]
        );
    }
}

#[test]
fn state_snapshot_golden() {
    let golden = golden("hub_presence");
    for case in cases(&golden, "snapshots") {
        let name = case["name"].as_str().unwrap();
        let kit = kit();
        let (ws, _) = browser();
        if name != "unknown worker" {
            kit.edit("w", |st| {
                if case["worker_online"] == true {
                    st.worker_ws = Some(worker().0);
                }
                st.input_mode = parse_input_mode(case["input_mode"].as_str().unwrap()).unwrap();
                let by_me = name.contains("by me") || name.starts_with("my");
                if by_me || name == "hijacked by someone else" {
                    st.hijack_owner = Some(if by_me { ws.clone() } else { browser().0 });
                    st.hijack_owner_expires_at = if name.starts_with("my") {
                        Some(NOW - 1.0)
                    } else if name.starts_with("perpetual") {
                        None
                    } else {
                        Some(NOW + 1.0)
                    };
                }
                if name.contains("rest") {
                    st.hijack_session = Some(session("h", NOW + 1.0));
                }
            });
        }
        let got = kit.hub.register_browser_state_snapshot("w", &ws);
        assert_eq!(got.is_hijacked, case["is_hijacked"], "{name}");
        assert_eq!(got.hijacked_by_me, case["hijacked_by_me"], "{name}");
        assert_eq!(got.worker_online, case["worker_online"], "{name}");
        assert_eq!(got.input_mode.as_str(), case["input_mode"], "{name}");
    }
}

#[test]
fn mono_to_wall_golden() {
    let golden = golden("hub_frames");
    let kit = kit();
    kit.clock.set_wall(golden["wall"].as_f64().unwrap());
    kit.clock.set_monotonic(golden["mono"].as_f64().unwrap());
    for case in cases(&golden, "mono_to_wall") {
        if let Some(mono) = case["mono"].as_f64() {
            assert_eq!(kit.hub.mono_to_wall(mono), case["wall"].as_f64().unwrap());
        }
    }
}

#[test]
fn registry() {
    let hub = kit().hub;
    let registry = hub.registry();
    assert!(registry.is_empty() && registry.keys().is_empty() && registry.all().is_empty());
    assert_eq!(
        registry.require("w'").unwrap_err().to_string(),
        "worker not found: \"w'\""
    );
    registry.put("b", WorkerTermState::new(1.0));
    registry.put("a", WorkerTermState::new(2.0));
    assert_eq!(
        registry
            .set_default("a", WorkerTermState::new(3.0))
            .last_activity_at,
        2.0
    );
    assert_eq!(
        registry
            .set_default("c", WorkerTermState::new(3.0))
            .last_activity_at,
        3.0
    );
    assert_eq!(registry.keys(), ["a", "b", "c"]);
    assert_eq!((registry.len(), registry.all().len()), (3, 3));
    assert_eq!(registry.require("a").unwrap().last_activity_at, 2.0);
    assert!(registry.contains("a") && registry.discard("a") && !registry.discard("a"));
    assert!(!registry.contains("a"));
    assert_eq!(registry.pop("b").unwrap().last_activity_at, 1.0);
    assert!(registry.pop("b").is_none() && registry.get("b").is_none());
    assert!(registry.graphical_session("c").is_none());
    assert!(registry.set_graphical_session("zz", None).is_err());
}

#[test]
fn settings_have_floors() {
    let hub = kit_with(|c| {
        c.max_ws_message_bytes = 1;
        c.max_input_chars = 1;
        c.max_buffer_chars = 1;
        c.max_event_data_chars = 1;
        c.browser_control_rate_limit_per_sec = 0.0;
        c.event_deque_maxlen = 0;
        c.resume_ttl_s = f64::NAN;
        c.ws_idle_timeout_s = -1.0;
        c.behavioral_audit_interval_s = 0.0;
        c.max_connections_per_principal = 0;
        c.max_workers = 0;
        c.worker_token = Some("t".to_owned());
        c.worker_frame_on_invalid = WorkerFrameOnInvalid::Reject;
    })
    .hub;
    let c = hub.config();
    assert_eq!(
        (hub.max_ws_message_bytes(), hub.max_input_chars()),
        (1024, 100)
    );
    assert_eq!((c.max_buffer_chars, c.max_event_data_chars), (100, 256));
    assert_eq!(
        (
            hub.browser_rate_limit_per_sec(),
            hub.browser_control_rate_limit_per_sec()
        ),
        (30.0, 0.1)
    );
    assert_eq!(
        (c.event_deque_maxlen, c.resume_ttl_s, c.ws_idle_timeout_s),
        (1, 1.0, 10.0)
    );
    assert_eq!(c.behavioral_audit_interval_s, 1.0);
    assert_eq!((c.max_connections_per_principal, c.max_workers), (1, 1));
    assert_eq!(
        (hub.is_worker_token("t"), hub.worker_frame_on_invalid()),
        (true, WorkerFrameOnInvalid::Reject)
    );
    let defaults = TermHubConfig::default();
    assert_eq!(
        (defaults.max_connections_per_principal, defaults.max_workers),
        (25, 10_000)
    );
    let bad = TermHubConfig {
        rest_send_rate_limit_per_sec: f64::NAN,
        ..TermHubConfig::default()
    };
    assert!(TermHub::new(bad).is_err());
    assert!(format!("{hub:?}{:?}{:?}", hub.config(), hub.registry()).contains("TermHub"));
}

#[tokio::test]
async fn callbacks_cannot_break_the_hub() {
    let hub = kit_with(|c| {
        c.on_metric = Some(Arc::new(|_, _| panic!("metric")));
        c.on_hijack_changed = Some(Arc::new(|worker, _, _| match worker {
            "err" => Err("refused".into()),
            _ => panic!("changed"),
        }));
    })
    .hub;
    hub.metric("m", 1);
    hub.notify_hijack_changed("err", true, None);
    hub.notify_hijack_changed("panic", true, None);
    let bare = TermHub::new(TermHubConfig::default()).unwrap();
    bare.metric("m", 1);
    bare.notify_hijack_changed("w", true, None);
}

#[tokio::test]
async fn shutdown_counts_what_it_cancels() {
    let hub = kit().hub;
    hub.spawn_background(async {});
    settle().await;
    hub.spawn_background(std::future::pending());
    hub.spawn_background(std::future::pending());
    assert_eq!(hub.shutdown().await, 2);
    assert_eq!(hub.shutdown().await, 0);
}

#[test]
fn activity_and_errors() {
    let kit = kit();
    kit.hub.touch_activity("nobody");
    kit.hub.get_or_create("w");
    kit.clock.set_monotonic(NOW + 5.0);
    kit.hub.touch_activity("w");
    assert_eq!(kit.hub.get_or_create("w").last_activity_at, NOW + 5.0);
    assert_eq!(parse_input_mode("open"), Ok(InputMode::Open));
    assert_eq!(
        parse_input_mode("x").unwrap_err().to_string(),
        "invalid input mode: 'x'"
    );
    let secret = format!("{:?}{:?}", session("top-secret", 1.0), kit.state("w"));
    assert!(!secret.contains("top-secret"));
}

/// A blank token is none, and only the token itself is one.
#[test]
fn a_hub_without_a_token_admits_nobody_unasked() {
    for (token, open, admitted) in [
        (None, false, [false, false, false]),
        (Some(" \t"), false, [false, false, false]),
        (Some(" \t"), true, [true, true, true]),
        (Some("t"), true, [false, true, false]),
        (Some("t"), false, [false, true, false]),
    ] {
        let kit = kit_with(|c| {
            c.worker_token = token.map(str::to_owned);
            c.allow_workers_without_token = open;
        });
        let presented = ["", "t", " \t"];
        assert_eq!(presented.map(|p| kit.hub.admits_worker(p)), admitted);
        let is_token = presented.map(|p| kit.hub.is_worker_token(p));
        assert_eq!(is_token, [false, token == Some("t"), false]);
    }
}
