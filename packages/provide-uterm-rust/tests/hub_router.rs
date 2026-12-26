// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Frames between workers and browsers, the event ring and output redaction.

#![cfg(test)]
#![allow(clippy::float_cmp)] // manual clock values are exact

mod hub_kit;

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use hub_kit::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::frames::*;
use provide_uterm::hub::*;
use provide_uterm::redaction::{RedactionRule, StreamRedactor};
use serde_json::{json, Value};

const AWS_KEY: &str = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
const AWS_REDACTED: &str = "[AWS_ACCESS_KEY_REDACTED]";

fn term(data: &str) -> Event {
    object(json!({"type": "term", "data": data}))
}

fn snapshot(screen: &str) -> Event {
    object(json!({"type": "snapshot", "screen": screen, "ts": 1.0}))
}

fn gated() -> (Kit, Arc<ViewerGate>) {
    let gate = Arc::new(ViewerGate::default());
    let kit = kit_with(|c| c.output_policy_gate = Some(gate.clone()));
    (kit, gate)
}

#[test]
fn encoding_goldens() {
    for case in cases(&golden("hub_router"), "browser_frames") {
        let message = object(case["message"].clone());
        assert_eq!(
            encode_browser_frame(&message),
            case["encoded"],
            "{}",
            case["name"]
        );
    }
    for case in cases(&golden("hub_frames"), "frames") {
        let message = object(case["message"].clone());
        assert_eq!(
            encode_worker_frame(&message),
            case["encoded"],
            "{}",
            case["name"]
        );
    }
}

/// The builders the hub's frames come from. They leave out what is null.
#[test]
fn frame_builder_golden() {
    let golden = golden("hubframes");
    let ts = golden["ts"].as_f64();
    let state = |owner: Option<&str>, at, mode: &str| {
        make_hijack_state_frame(owner.is_some(), owner.map(str::to_owned), at, mode)
    };
    let built: [Box<dyn Frame>; 13] = [
        Box::new(make_error_frame("something went wrong")),
        Box::new(make_error_frame("")),
        Box::new(make_pong_frame(ts)),
        Box::new(make_heartbeat_ack_frame(1_700_000_030.5, ts)),
        Box::new(make_worker_connected_frame("w1", ts)),
        Box::new(make_worker_disconnected_frame("w1", ts)),
        Box::new(make_term_frame("hello", ts)),
        Box::new(make_term_frame("", ts)),
        Box::new(make_analysis_frame("done", Some(json!({"x": 1})), ts)),
        Box::new(make_analysis_frame("done", None, ts)),
        Box::new(state(Some("u1"), Some(1_700_000_060.5), "hijack")),
        Box::new(state(None, None, "open")),
        Box::new(HelloFrame {
            worker_id: Some("w1".to_owned()),
            ..make_hello_frame_with_defaults()
        }),
    ];
    for (frame, case) in built.iter().zip(cases(&golden, "frames")) {
        let mut wanted = object(case["frame"].clone());
        wanted.retain(|_, value| !value.is_null());
        assert_eq!(frame.to_payload().unwrap(), wanted, "{}", case["name"]);
    }
}

#[tokio::test]
async fn hijack_state_golden() {
    for case in cases(&golden("hub_router"), "owners") {
        let name = case["name"].as_str().unwrap();
        let kit = kit();
        let (ws, _) = kit.browser("w", Role::Viewer).await;
        kit.edit("w", |st| {
            let (mine, live) = (case["holds_lease"] == true, case["is_dashboard"] == true);
            if mine || live {
                st.hijack_owner = Some(if mine { ws.clone() } else { browser().0 });
                st.hijack_owner_expires_at = Some(if live { NOW + 5.0 } else { NOW });
            }
            if case["is_rest"] == true {
                st.hijack_session = Some(session("h", NOW + 7.0));
            }
        });
        let got = kit.hub.hijack_state_msg_for("w", &ws).to_payload().unwrap();
        for key in ["hijacked", "owner", "input_mode"] {
            assert_eq!(
                got.get(key).unwrap_or(&Value::Null),
                &case["frame"][key],
                "{name} {key}"
            );
        }
        // The corpus was made without expiries; the REST lease's comes first.
        let expires = match (case["is_rest"] == true, case["is_dashboard"] == true) {
            (true, _) => json!(WALL + 7.0),
            (false, true) => json!(WALL + 5.0),
            _ => Value::Null,
        };
        assert_eq!(
            got.get("lease_expires_at").unwrap_or(&Value::Null),
            &expires,
            "{name}"
        );
    }
    let unknown = kit()
        .hub
        .hijack_state_msg_for("nope", &browser().0)
        .to_payload()
        .unwrap();
    assert_eq!(unknown["hijacked"], false);
}

#[tokio::test]
async fn broadcast_reaches_live_browsers_and_drops_dead_ones() {
    let kit = kit();
    kit.hub.broadcast("nope", &term("x")).await.unwrap();
    let (_, wire) = kit.worker("w").await;
    let (_, a) = kit.browser("w", Role::Viewer).await;
    let (owner, b) = kit.browser("w", Role::Admin).await;
    kit.hub.broadcast("w", &term("hi \u{10}")).await.unwrap();
    assert_eq!(
        (a.raw(), b.raw()),
        (vec!["hi \u{10}\u{10}".to_owned()], a.raw())
    );
    kit.hub.try_acquire_ws_hijack("w", &owner).await.unwrap();
    a.take();
    b.die();
    kit.hub.broadcast("w", &term("more")).await.unwrap();
    assert_eq!(a.types(), ["data", "hijack_state"]);
    assert_eq!(a.frames()[1]["hijacked"], false);
    assert_eq!(kit.hub.browser_count("w"), 1);
    assert_eq!(wire.frames()[0]["owner"], "dead-socket");
}

#[tokio::test]
async fn hijack_state_is_sent_again_without_the_dead() {
    let kit = kit();
    kit.hub.broadcast_hijack_state("nope").await;
    kit.worker("w").await;
    let (_, a) = kit.browser("w", Role::Viewer).await;
    let (owner, b) = kit.browser("w", Role::Admin).await;
    kit.hub.try_acquire_ws_hijack("w", &owner).await.unwrap();
    kit.hub.broadcast_hijack_state("w").await;
    assert_eq!(a.take()[0]["owner"], "other");
    assert_eq!(b.take()[0]["owner"], "me");
    b.die();
    kit.hub.broadcast_hijack_state("w").await;
    let states: Vec<_> = a.frames().iter().map(|f| f["hijacked"].clone()).collect();
    assert_eq!(states, [true, false]);
}

#[tokio::test(start_paused = true)]
async fn a_browser_that_takes_nothing_does_not_stop_the_others() {
    let kit = kit();
    let (_, stuck) = kit.browser("w", Role::Viewer).await;
    let (_, fine) = kit.browser("w", Role::Viewer).await;
    stuck.stall();
    kit.hub.broadcast("w", &term("x")).await.unwrap();
    assert_eq!(fine.data(), "x");
    assert_eq!(kit.hub.browser_count("w"), 1);
}

#[tokio::test]
async fn startup_window() {
    let kit = kit();
    let (ws, wire) = browser();
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    let http = |url: &str| object(json!({"type": "http_req", "url": url, "_channel": "http"}));
    let frames = [
        http("/0"),
        snapshot("old"),
        term("lost"),
        object(json!({"type": "presence_sync"})),
        object(json!({"type": "presence_update"})),
        snapshot("new"),
        object(json!({"type": "presence_leave"})),
        object(json!({"type": "control_transfer"})),
        http("/1"),
    ];
    for frame in &frames {
        kit.hub.broadcast("w", frame).await.unwrap();
    }
    kit.hub.broadcast_hijack_state("w").await;
    assert!(wire.raw().is_empty());
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    let expected = [
        "http_req",
        "presence_sync",
        "snapshot",
        "presence_leave",
        "control_transfer",
        "http_req",
        "hijack_state",
    ];
    assert_eq!(wire.types(), expected);
    assert_eq!(wire.of_type("snapshot")[0]["screen"], "new");
    kit.hub.broadcast("w", &term("live")).await.unwrap();
    assert_eq!(wire.data(), "live");
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    kit.hub.activate_browser_broadcasts("w", &browser().0).await;
    assert_eq!(wire.frames().len(), expected.len() + 1);
}

#[tokio::test]
async fn the_startup_backlog_is_bounded() {
    let kit = kit();
    let (ws, wire) = browser();
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    for n in 0..300 {
        let frame = object(json!({"type": "http_req", "n": n, "_channel": "http"}));
        kit.hub.broadcast("w", &frame).await.unwrap();
    }
    kit.hub.broadcast("w", &snapshot("s")).await.unwrap();
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    let frames = wire.frames();
    assert_eq!(frames.len(), 257);
    assert_eq!(
        (&frames[0]["n"], &frames[255]["n"]),
        (&json!(0), &json!(255))
    );
}

#[tokio::test]
async fn a_socket_that_cannot_take_its_backlog_stays_silent() {
    let kit = kit();
    let (ws, wire) = browser();
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    kit.hub.broadcast("w", &snapshot("s")).await.unwrap();
    wire.die();
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    kit.hub.broadcast("w", &term("x")).await.unwrap();
    assert_eq!(kit.hub.browser_count("w"), 1);
    // One that leaves first is sent nothing at all.
    let (gone, wire) = browser();
    kit.hub
        .register_browser("w", &gone, Role::Viewer, true)
        .await
        .unwrap();
    kit.hub.broadcast("w", &snapshot("s")).await.unwrap();
    kit.hub
        .cleanup_browser_disconnect("w", &gone, false)
        .await
        .unwrap();
    kit.hub.activate_browser_broadcasts("w", &gone).await;
    assert!(wire.raw().is_empty());
}

#[tokio::test]
async fn send_worker() {
    let kit = kit();
    let input = object(json!({"type": "input", "data": "ls\r"}));
    assert!(!kit.hub.send_worker("w", &input, None).await);
    let (_, wire) = kit.worker("w").await;
    assert!(kit.hub.send_worker("w", &input, None).await);
    let resize = object(json!({"type": "resize", "cols": 80}));
    assert!(kit.hub.send_worker("w", &resize, None).await);
    assert_eq!(wire.types(), ["data", "resize"]);
    wire.die();
    assert!(!kit.hub.send_worker("w", &input, None).await);
    assert!(!kit.hub.has_worker_socket("w"));

    let (conn, wire) = tunnel_worker();
    kit.hub.register_worker("t", &conn, false).await.unwrap();
    kit.hub.set_worker_tunnel_flag("t", true);
    for kind in [
        "http_action",
        "http_intercept_toggle",
        "http_inspect_toggle",
        "resize",
    ] {
        assert!(
            kit.hub
                .send_worker("t", &object(json!({"type": kind})), None)
                .await
        );
    }
    assert!(kit.hub.send_worker("t", &input, None).await);
    // Input that is no text is nothing a tunnel can carry.
    assert!(
        kit.hub
            .send_worker("t", &object(json!({"type": "input", "data": 7})), None)
            .await
    );
    let sent = [
        "http:http_action",
        "http:http_intercept_toggle",
        "http:http_inspect_toggle",
        "input:ls\r",
    ];
    assert_eq!(wire.raw(), sent);
}

#[tokio::test]
async fn requests() {
    let kit = kit();
    assert!(!kit.hub.request_snapshot("w").await && !kit.hub.request_analysis("w").await);
    let (_, wire) = kit.worker("w").await;
    assert!(kit.hub.request_snapshot("w").await && kit.hub.request_analysis("w").await);
    let frames = wire.frames();
    let types: Vec<_> = frames.iter().map(kind).collect();
    assert_eq!(
        json!(types),
        golden("hub_presence")["control_frames"]["types"]
    );
    assert_ne!(frames[0]["req_id"], frames[1]["req_id"]);
    assert_eq!(frames[0]["ts"], WALL);
    let hub = TermHub::new(TermHubConfig::default()).unwrap();
    let (conn, wire) = worker();
    hub.register_worker("w", &conn, false).await.unwrap();
    hub.request_snapshot("w").await;
    assert_eq!(wire.frames()[0]["req_id"].as_str().unwrap().len(), 36);
}

#[tokio::test]
async fn event_ring() {
    let bus = Arc::new(EventBus::new(EventBusOptions::default()));
    let kit = kit_with(|c| {
        c.event_bus = Some(Arc::clone(&bus));
        c.max_event_data_chars = 256;
        c.event_deque_maxlen = 3;
    });
    assert_eq!(kit.hub.append_event("nope", "x", Event::new())["seq"], 0);
    assert!(kit.hub.get_recent_events("nope", 5).is_empty());
    kit.hub.get_or_create("w");
    let watching = bus.watch("w", None, None).unwrap();
    let event = kit
        .hub
        .append_event("w", "term", object(json!({"data": "é".repeat(300)})));
    assert_eq!(
        (&event["seq"], &event["ts"], &event["type"]),
        (&json!(1), &json!(WALL), &json!("term"))
    );
    assert_eq!(event["data"]["data"], "é".repeat(256));
    let Some(Delivery::Event(seen)) = watching.try_recv() else {
        panic!()
    };
    assert_eq!((&seen["seq"], &seen["worker_id"]), (&json!(1), &json!("w")));
    for _ in 0..4 {
        kit.hub.append_event("w", "x", Event::new());
    }
    let seqs = |limit| -> Vec<u64> {
        let events = kit.hub.get_recent_events("w", limit);
        events.iter().map(|e| e["seq"].as_u64().unwrap()).collect()
    };
    assert_eq!(
        (seqs(0), seqs(2), seqs(usize::MAX)),
        (vec![5], vec![4, 5], vec![3, 4, 5])
    );
    let big = kit_with(|_| {});
    big.hub.get_or_create("w");
    for _ in 0..600 {
        big.hub.append_event("w", "x", Event::new());
    }
    assert_eq!(big.hub.get_recent_events("w", 600).len(), 500);
}

/// The ring is readable by people the terminal is not, so secrets never enter.
#[tokio::test]
async fn the_event_ring_is_redacted() {
    let kit = kit();
    kit.hub.get_or_create("w");
    let append =
        |kind: &str, data: Value| kit.hub.append_event("w", kind, object(data))["data"].clone();
    assert_eq!(
        append("term", json!({"data": AWS_KEY})),
        json!({"data": AWS_REDACTED})
    );
    assert_eq!(append("term", json!({"data": 7})), json!({"data": 7}));
    let screen =
        json!({"screen": AWS_KEY, "raw_tail": AWS_KEY, "prompt_detected": {"a": [AWS_KEY]}});
    let redacted = json!({"screen": AWS_REDACTED, "raw_tail": AWS_REDACTED, "prompt_detected": {"a": [AWS_REDACTED]}});
    assert_eq!(append("snapshot", screen), redacted);
    let analysis = json!({"formatted": AWS_KEY, "raw": [AWS_KEY]});
    assert_eq!(
        append("analysis", analysis),
        json!({"formatted": AWS_REDACTED, "raw": [AWS_REDACTED]})
    );
    let note = append(
        "annotation",
        json!({"content": AWS_KEY, "meta": {"password": "hunter2"}}), // pragma: allowlist secret
    );
    assert_eq!(note["content"], AWS_REDACTED);
    assert!(!note.to_string().contains("hunter2"));
    assert_eq!(
        append("input_send", json!({"keys": "x"})),
        json!({"keys": "x"})
    );
}

#[tokio::test]
async fn snapshot_commit() {
    let kit = kit();
    let (conn, _) = kit.worker("w").await;
    let (_, seen) = kit.browser("w", Role::Viewer).await;
    let frame = object(json!({
        "type": "snapshot", "screen": AWS_KEY, "ts": 1.0, "prompt_detected": {"prompt_id": "sh"},
    }));
    let committed = kit.hub.commit_snapshot_event("w", &frame, &conn).unwrap();
    assert_eq!(
        (&committed["screen"], &committed["event_seq"]),
        (&json!(AWS_KEY), &json!(1))
    );
    let event = &kit.hub.get_recent_events("w", 1)[0];
    assert_eq!(
        (&event["type"], &event["data"]["type"]),
        (&json!("snapshot"), &json!("snapshot"))
    );
    assert_eq!(
        (&event["data"]["screen"], &event["data"]["prompt_id"]),
        (&json!(AWS_REDACTED), &json!("sh"))
    );
    assert_eq!(event["data"]["event_seq"], 1);
    kit.hub
        .broadcast_snapshot("w", &committed, &conn)
        .await
        .unwrap();
    assert_eq!(seen.take().len(), 1);
    // A newer screen or connection makes it obsolete.
    let newer = kit.hub.commit_snapshot_event("w", &frame, &conn).unwrap();
    kit.hub
        .broadcast_snapshot("w", &committed, &conn)
        .await
        .unwrap();
    kit.worker("w").await;
    kit.hub
        .broadcast_snapshot("w", &newer, &conn)
        .await
        .unwrap();
    assert!(seen.raw().is_empty());
    kit.take_log();
    assert!(kit.hub.commit_snapshot_event("w", &frame, &conn).is_none());
    assert_eq!(kit.take_log(), ["metric:snapshot_commit_dropped"]);
    assert_eq!(kit.state("w").event_seq, 2);
}

#[tokio::test]
async fn output_is_redacted_by_role() {
    let (kit, gate) = gated();
    kit.worker("w").await;
    let (viewer, a) = kit.browser("w", Role::Viewer).await;
    let (_, b) = kit.browser("w", Role::Viewer).await;
    let (admin, c) = kit.browser("w", Role::Admin).await;
    kit.hub.broadcast("w", &term("a secret")).await.unwrap();
    assert_eq!(
        (a.data(), b.data(), c.data()),
        ("a ***".into(), "a ***".into(), "a secret".into())
    );
    assert_eq!(gate.asked.swap(0, Ordering::SeqCst), 2, "once per role");
    kit.hub
        .broadcast("w", &object(json!({"type": "note", "data": "secret"})))
        .await
        .unwrap();
    assert_eq!(
        a.of_type("note")[0]["data"],
        "secret",
        "not terminal content"
    );
    assert_eq!(gate.asked.load(Ordering::SeqCst), 0);

    kit.hub
        .update_last_snapshot("w", object(json!({"screen": "secret"})));
    let last = |ws: Option<&BrowserConn>| {
        let (hub, ws) = (kit.hub.clone(), ws.cloned());
        async move {
            hub.get_last_snapshot("w", ws.as_ref())
                .await
                .unwrap()
                .unwrap()["screen"]
                .clone()
        }
    };
    assert_eq!(last(None).await, "secret");
    assert_eq!(last(Some(&viewer)).await, "***");
    assert_eq!(last(Some(&admin)).await, "secret");
    assert_eq!(
        kit.hub.get_last_snapshot("nope", Some(&viewer)).await,
        Ok(None)
    );
    let texts = ["secret".to_owned(), "plain".to_owned()];
    let seen = kit
        .hub
        .redact_texts_for_recipient("w", &texts, &viewer)
        .await
        .unwrap();
    assert_eq!(seen, ["***", "plain"]);
    assert_eq!(
        kit.hub
            .redact_texts_for_recipient("w", &texts, &admin)
            .await
            .unwrap(),
        texts
    );
    let as_admin = BrowserConn::recipient(Some(principal("root", &["admin"])));
    assert_eq!(
        kit.hub
            .redact_texts_for_recipient("w", &texts, &as_admin)
            .await
            .unwrap(),
        texts
    );
    let as_nobody = BrowserConn::recipient(None);
    assert_eq!(
        kit.hub
            .redact_texts_for_recipient("w", &texts, &as_nobody)
            .await
            .unwrap(),
        seen
    );
}

/// A browser that is still starting up must not get past the policy either.
#[tokio::test]
async fn the_startup_backlog_is_redacted() {
    let (kit, gate) = gated();
    for (role, expected) in [(Role::Viewer, "***"), (Role::Admin, "secret")] {
        let (ws, wire) = browser();
        kit.hub
            .register_browser("w", &ws, role, true)
            .await
            .unwrap();
        kit.hub.broadcast("w", &snapshot("secret")).await.unwrap();
        kit.hub.activate_browser_broadcasts("w", &ws).await;
        assert_eq!(wire.frames()[0]["screen"], expected);
    }
    let (ws, wire) = browser();
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    kit.hub.broadcast("w", &snapshot("secret")).await.unwrap();
    gate.broken.store(true, Ordering::SeqCst);
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    assert!(wire.raw().is_empty());
    assert_eq!(wire.closes(), [(1011, "output policy failed".to_owned())]);
}

/// The corpus's rules for each role.
struct ByRole(Value);

#[async_trait::async_trait]
impl OutputPolicyGate for ByRole {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        let role = context.role.map_or("", Role::as_str);
        let rules = self.0[role].as_array().cloned().unwrap_or_default();
        let text = |rule: &Value, key: &str| rule[key].as_str().unwrap().to_owned();
        Ok(rules
            .iter()
            .map(|rule| RedactionRule::new(text(rule, "pattern"), text(rule, "replacement")))
            .collect())
    }
}

#[tokio::test]
async fn startup_window_golden() {
    let golden = golden("security_output");
    let rows = cases(&golden, "startup_window");
    assert_eq!(rows.len(), 6);
    for row in rows {
        let policy = row["policy"].clone();
        let kit = kit_with(|c| {
            if !policy.is_null() {
                c.output_policy_gate = Some(Arc::new(ByRole(policy)));
            }
        });
        kit.worker("w1").await;
        let (ws, wire) = browser();
        let role = if row["role"] == "admin" {
            Role::Admin
        } else {
            Role::Viewer
        };
        kit.hub
            .register_browser("w1", &ws, role, true)
            .await
            .unwrap();
        for frame in row["broadcast"].as_array().unwrap() {
            let frame = object(frame.clone());
            kit.hub.broadcast("w1", &frame).await.unwrap();
        }
        assert!(wire.raw().is_empty());
        kit.hub.activate_browser_broadcasts("w1", &ws).await;
        assert_eq!(json!(wire.frames()), row["released"], "{}", row["name"]);
    }
}

/// What a browser learns, once it is let in, of what changed since it was
/// registered.
#[tokio::test]
async fn startup_states_golden() {
    let golden = golden("security_output");
    let rows = cases(&golden, "startup_states");
    assert_eq!(rows.len(), 10);
    for row in rows {
        let kit = kit();
        let hub = &kit.hub;
        kit.worker("w1").await;
        let (driver, _) = kit.browser("w1", Role::Admin).await;
        let (late, wire) = browser();
        hub.register_browser("w1", &late, Role::Viewer, true)
            .await
            .unwrap();
        for step in row["steps"].as_array().unwrap() {
            match step.as_str().unwrap() {
                "hijack" => {
                    hub.try_acquire_ws_hijack("w1", &driver).await.unwrap();
                    hub.broadcast_hijack_state("w1").await;
                }
                "release" => {
                    hub.try_release_ws_hijack("w1", &driver).await.unwrap();
                    hub.broadcast_hijack_state("w1").await;
                }
                "open" => hub.set_input_mode("w1", InputMode::Open).await.unwrap(),
                "hijack mode" => hub.set_input_mode("w1", InputMode::Hijack).await.unwrap(),
                other => {
                    let frame = object(json!({"type": other}));
                    hub.broadcast("w1", &frame).await.unwrap();
                }
            }
        }
        assert!(wire.raw().is_empty());
        hub.activate_browser_broadcasts("w1", &late).await;
        let mut released = wire.frames();
        for frame in &mut released {
            frame.remove("ts");
            if let Some(until @ Value::Number(_)) = frame.get_mut("lease_expires_at") {
                *until = json!("a time");
            }
        }
        let mut wanted = row["released"].clone();
        for frame in wanted.as_array_mut().unwrap() {
            // A field without a value is left out here.
            frame.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        }
        assert_eq!(json!(released), wanted, "{}", row["name"]);
    }
}

#[tokio::test]
async fn nothing_is_sent_when_the_policy_cannot_answer() {
    let (kit, gate) = gated();
    let (ws, wire) = kit.browser("w", Role::Viewer).await;
    kit.hub.update_last_snapshot("w", snapshot("secret"));
    gate.broken.store(true, Ordering::SeqCst);
    assert!(matches!(
        kit.hub.broadcast("w", &term("x")).await,
        Err(HubError::Policy(_))
    ));
    assert!(kit.hub.get_last_snapshot("w", Some(&ws)).await.is_err());
    assert!(kit
        .hub
        .redact_texts_for_recipient("w", &["x".to_owned()], &ws)
        .await
        .is_err());
    assert!(kit
        .hub
        .redact_frame_for_recipient("w", &term("x"), &ws)
        .await
        .is_err());
    assert!(wire.raw().is_empty());
    assert_eq!(kit.hub.browser_count("w"), 1);
}

struct Rules(Vec<RedactionRule>);

#[async_trait::async_trait]
impl OutputPolicyGate for Rules {
    async fn get_redaction_rules(
        &self,
        _: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        Ok(self.0.clone())
    }
}

#[tokio::test]
async fn gates() {
    let sent = |gate: Arc<dyn OutputPolicyGate>| async move {
        let kit = kit_with(|c| c.output_policy_gate = Some(gate));
        let (_, wire) = kit.browser("w", Role::Viewer).await;
        kit.hub
            .broadcast("w", &term(AWS_KEY))
            .await
            .map(|()| wire.data())
    };
    assert_eq!(sent(Arc::new(NoOpOutputPolicyGate)).await.unwrap(), AWS_KEY);
    assert_eq!(
        sent(Arc::new(DefaultRulesOutputPolicyGate)).await.unwrap(),
        AWS_REDACTED
    );
    // Rules over the limits must not turn into no rules.
    let absurd = vec![RedactionRule::new("x", "y"); 100_000];
    assert!(sent(Arc::new(Rules(absurd))).await.is_err());
}

#[test]
fn frame_field_redaction() {
    let redactor = StreamRedactor::new(&[RedactionRule::new("secret", "***")]).unwrap();
    let check = |frame: Value, expected: Value| {
        assert_eq!(
            Value::Object(redact_frame_fields(&object(frame), &redactor)),
            expected
        );
    };
    check(json!({"type": "term"}), json!({"type": "term", "data": ""}));
    check(
        json!({"type": "snapshot", "screen": "secret", "raw_tail": 7, "cols": 80}),
        json!({"type": "snapshot", "screen": "***", "raw_tail": 7, "cols": 80}),
    );
    check(
        json!({"type": "analysis", "formatted": null, "raw": {"k": ["secret", 1, null]}}),
        json!({"type": "analysis", "formatted": "None", "raw": {"k": ["***", 1, null]}}),
    );
    check(
        json!({"type": "resize", "data": "secret"}),
        json!({"type": "resize", "data": "secret"}),
    );
}

#[test]
fn go_redaction_corpus() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-go/hub/testdata/redaction_parity.json"
    );
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let redactor = StreamRedactor::new(&provide_uterm::redaction::default_rules()).unwrap();
    let mut differing = BTreeMap::new();
    for case in corpus["cases"].as_array().unwrap() {
        let got = redactor.redact(case["input"].as_str().unwrap());
        if got != case["full_python"] {
            differing.insert(case["input"].to_string(), got);
        }
    }
    assert!(differing.is_empty(), "{differing:?}");
}
