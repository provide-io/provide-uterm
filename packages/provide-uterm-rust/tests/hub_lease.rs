// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The hijack lease: acquire, extend, release, expire.

#![cfg(test)]
#![allow(clippy::float_cmp)] // manual clock values are exact

mod hub_kit;

use std::sync::Arc;

use hub_kit::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::*;
use serde_json::{json, Value};

fn lease_kit() -> Kit {
    kit_with(|c| c.dashboard_hijack_lease_s = 30)
}

fn request(id: &str) -> RestHijackRequest {
    RestHijackRequest {
        owner: "op".to_owned(),
        lease_s: 90,
        hijack_id: id.to_owned(),
        acquired_by: Some("alice".to_owned()),
    }
}

fn hold(kit: &Kit, ws: &BrowserConn, expires_at: Option<f64>) {
    kit.edit("w", |st| {
        st.hijack_owner = Some(ws.clone());
        st.hijack_owner_expires_at = expires_at;
    });
}

fn lend(kit: &Kit, expires_at: f64) {
    kit.edit("w", |st| {
        st.hijack_session = Some(session("h1", expires_at));
    });
}

#[test]
fn expirations_golden() {
    for case in cases(&golden("hub_lease"), "compute_expirations") {
        let mut st = WorkerTermState::new(NOW);
        st.hijack_owner = case["owner"].as_str().map(|_| browser().0);
        st.hijack_owner_expires_at = case["owner_expires_at"].as_f64();
        st.hijack_session = case["session_expires_at"]
            .as_f64()
            .map(|at| session("h1", at));
        let (browser, rest) = compute_lease_expirations(&st, NOW);
        assert_eq!(
            json!([browser, rest]),
            json!([case["browser_expired"], case["rest_expired"]])
        );
        assert_eq!(st.hijack_owner.is_some(), !case["owner_after"].is_null());
        assert_eq!(
            st.hijack_session.is_some(),
            !case["session_after"].is_null()
        );
    }
}

/// Puts the worker in the situation a corpus case names. Returns what must
/// stay alive for it to last.
async fn arrange(kit: &Kit, name: &str) -> (Option<Arc<Wire>>, Vec<tokio::task::JoinHandle<()>>) {
    if name == "unknown worker" {
        return (None, Vec::new());
    }
    let (conn, wire) = kit.worker("w").await;
    let mut tasks = Vec::new();
    match name {
        "worker not connected" => {
            kit.hub.deregister_worker("w", &conn).await.unwrap();
        }
        "open input mode" | "open input mode is not a guard here" => {
            kit.hub.set_input_mode("w", InputMode::Open).await.unwrap();
        }
        "dashboard hijack held" => hold(kit, &browser().0, Some(NOW + 10.0)),
        "rest lease held" => lend(kit, NOW + 10.0),
        "another acquire reserving" => {
            wire.stall();
            let hub = kit.hub.clone();
            tasks.push(
                blocked(async move {
                    let _ = hub.try_acquire_rest_hijack("w", request("other")).await;
                })
                .await,
            );
        }
        "expired dashboard lease does not block" => hold(kit, &browser().0, Some(NOW - 1.0)),
        "expired rest lease does not block" => lend(kit, NOW - 1.0),
        "pause send fails" => wire.die(),
        "granted" => {}
        other => panic!("{other}"),
    }
    (Some(wire), tasks)
}

#[tokio::test]
async fn acquire_rest_golden() {
    for case in cases(&golden("hub_lease"), "acquire_rest") {
        let name = case["name"].as_str().unwrap();
        let kit = lease_kit();
        let (wire, _tasks) = arrange(&kit, name).await;
        let got = kit.hub.try_acquire_rest_hijack("w", request("new")).await;
        assert_eq!(got.is_ok(), case["ok"], "{name}");
        let reason = got.as_ref().err().map(ToString::to_string);
        assert_eq!(reason.as_deref(), case["reason"].as_str(), "{name}");
        let Some(wire) = wire else { continue };
        let st = kit.state("w");
        assert_eq!(st.worker_ws.is_none(), case["worker_ws_cleared"], "{name}");
        assert_eq!(
            !wire.of_type("control").is_empty(),
            case["pause_sent"],
            "{name}"
        );
        if let Ok(session) = got {
            assert_eq!(st.hijack_session.as_ref(), Some(&session));
            assert_eq!(session.hijack_id, case["session_hijack_id"]);
            assert_eq!(session.lease_expires_at, case["session_expires_at"]);
            assert_eq!(session.acquired_by.as_deref(), Some("alice"));
            assert_eq!(
                Value::Object(wire.frames()[0].clone()),
                json!({"type": "control", "action": "pause", "owner": "op", "ts": WALL, "hijack_id": "new"})
            );
        }
    }
}

#[tokio::test]
async fn acquire_ws_golden() {
    for case in cases(&golden("hub_lease"), "acquire_ws") {
        let name = case["name"].as_str().unwrap();
        let kit = lease_kit();
        let (wire, _tasks) = arrange(&kit, name).await;
        let ws = if wire.is_some() {
            kit.browser("w", Role::Admin).await.0
        } else {
            browser().0
        };
        let got = kit.hub.try_acquire_ws_hijack("w", &ws).await;
        assert_eq!(got.is_ok(), case["ok"], "{name}");
        assert_eq!(
            got.err().map(|e| e.to_string()).as_deref(),
            case["reason"].as_str(),
            "{name}"
        );
        if wire.is_some() {
            let st = kit.state("w");
            assert_eq!(
                st.hijack_owner.as_ref() == Some(&ws),
                case["owner_is_browser"],
                "{name}"
            );
            assert_eq!(
                st.hijack_owner_expires_at,
                case["owner_expires_at"].as_f64(),
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn touch_golden() {
    let golden = &golden("hub_lease")["touch"];
    let kit = lease_kit();
    let (ws, _) = kit.browser("w", Role::Admin).await;
    let check = |got: Option<f64>, key: &str| assert_eq!(got, golden[key].as_f64(), "{key}");
    check(kit.hub.touch_hijack_owner("w", None), "no_owner");
    hold(&kit, &ws, Some(NOW + 1.0));
    check(kit.hub.touch_hijack_owner("w", None), "default_ttl");
    check(kit.hub.touch_hijack_owner("w", Some(120)), "explicit");
    check(kit.hub.touch_hijack_owner("w", Some(9999)), "clamped_high");
    check(kit.hub.touch_hijack_owner("w", Some(0)), "clamped_low");
    check(kit.hub.touch_hijack_owner("nope", None), "unknown");
    check(kit.hub.touch_if_owner("w", &ws), "matching");
    check(kit.hub.touch_if_owner("w", &browser().0), "mismatched");
    hold(&kit, &ws, None);
    check(kit.hub.touch_hijack_owner("w", None), "perpetual_touch");
    // A lapsed lease stays lapsed: somebody may have taken the session since.
    hold(&kit, &ws, Some(NOW));
    assert_eq!(kit.hub.touch_hijack_owner("w", None), None);
    assert_eq!(kit.hub.touch_if_owner("w", &ws), None);
}

#[tokio::test]
async fn release_golden() {
    let golden = &golden("hub_lease")["release"];
    let unknown = lease_kit()
        .hub
        .try_release_ws_hijack("w", &browser().0)
        .await
        .unwrap();
    assert_eq!(unknown, Release::default());
    for (key, mine, expires, rest) in [
        ("owner_matches", true, 10.0, false),
        ("owner_mismatch", false, 10.0, false),
        ("owner_mismatch_with_rest", false, 10.0, true),
        ("released_with_rest_live", true, 10.0, true),
        ("lease_expired", true, -10.0, false),
    ] {
        for resume in [false, true] {
            let kit = lease_kit();
            let (_, wire) = kit.worker("w").await;
            let (ws, _) = kit.browser("w", Role::Admin).await;
            hold(
                &kit,
                &if mine { ws.clone() } else { browser().0 },
                Some(NOW + expires),
            );
            if rest {
                lend(&kit, NOW + 10.0);
            }
            let got = if resume {
                kit.hub.release_ws_hijack("w", &ws).await.unwrap()
            } else {
                kit.hub.try_release_ws_hijack("w", &ws).await.unwrap()
            };
            let want = &golden[key];
            assert_eq!(got.released, want["ok"], "{key}");
            assert_eq!(got.rest_active, want["rest_active"], "{key}");
            assert_eq!(got.needs_resume, got.released && !rest, "{key}");
            assert_eq!(got.resume_sent, got.needs_resume && resume, "{key}");
            assert_eq!(wire.frames().len(), usize::from(got.resume_sent), "{key}");
            assert_eq!(
                kit.state("w").hijack_owner.is_none(),
                want["owner_cleared"],
                "{key}"
            );
        }
    }
}

#[tokio::test]
async fn rest_lifecycle_golden() {
    let golden = &golden("hub_lease")["rest_lifecycle"];
    let kit = lease_kit();
    let hub = &kit.hub;
    let (_, wire) = kit.worker("w").await;
    lend(&kit, NOW + 10.0);
    let extend = |w, h, o| hub.extend_hijack_lease(w, h, o, 90);
    let check = |got: Option<f64>, key: &str| assert_eq!(got, golden[key].as_f64(), "{key}");
    check(extend("w", "h1", "operator"), "extended");
    check(extend("w", "nope", "operator"), "wrong_id");
    kit.take_log();
    check(extend("w", "h1", "impostor"), "wrong_owner");
    assert_eq!(
        kit.take_log(),
        ["metric:hijack_heartbeat_denied_owner_mismatch"]
    );
    check(extend("nope", "h1", "operator"), "unknown_worker");
    check(Some(hub.get_fresh_hijack_expiry("w", "h1", 0.0)), "fresh");
    check(
        Some(hub.get_fresh_hijack_expiry("w", "nope", -1.0)),
        "fresh_wrong_id",
    );
    check(
        Some(hub.get_fresh_hijack_expiry("nope", "h1", -2.0)),
        "fresh_unknown",
    );
    assert!(hub.check_hijack_valid("w", "h1"));
    assert!(!hub.check_hijack_valid("w", "nope") && !hub.check_hijack_valid("nope", "h1"));
    let released = |r: Release| json!([r.released, r.needs_resume]);
    assert_eq!(
        released(hub.release_rest_hijack("w", "h1").await.unwrap()),
        golden["released"]
    );
    assert_eq!(
        released(hub.release_rest_hijack("w", "h1").await.unwrap()),
        golden["released_twice"]
    );
    assert_eq!(wire.frames().len(), 0);
    lend(&kit, NOW + 10.0);
    hold(&kit, &browser().0, Some(NOW + 10.0));
    let got = hub.release_rest_hijack_and_resume("w", "h1").await.unwrap();
    assert_eq!(released(got), golden["released_with_dashboard"]);
    assert!(!got.resume_sent && wire.frames().is_empty());
    lend(&kit, NOW - 10.0);
    assert_eq!(hub.check_hijack_valid("w", "h1"), golden["valid_expired"]);
    // A heartbeat that comes too late does not bring the lease back.
    assert_eq!(extend("w", "h1", "operator"), None);
    kit.edit("w", |st| st.hijack_owner = None);
    let got = hub.release_rest_hijack_and_resume("w", "h1").await.unwrap();
    assert!(got.released && got.resume_sent);
    assert_eq!(wire.frames()[0]["owner"], "operator");
}

fn expected_log(calls: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for call in calls.as_array().unwrap() {
        match call.as_str().unwrap() {
            "metric" => out.push("metric:hijack_lease_expiries_total"),
            "recheck_and_resume" => out.extend(["resume", "changed:false:-"]),
            "append_event:hijack_lease_expired" => {
                out.push(r#"telemetry:hijack.expired:{"hijack_type":"rest"}"#);
            }
            "append_event:hijack_owner_expired" => {
                out.push(r#"telemetry:hijack.expired:{"hijack_type":"dashboard"}"#);
            }
            "broadcast_hijack_state" => out.push("browser"),
            "prune_if_idle" => {}
            other => panic!("{other}"),
        }
    }
    out.into_iter().map(str::to_owned).collect()
}

#[tokio::test]
async fn cleanup_golden() {
    let golden = golden("hub_lease");
    assert!(!lease_kit().hub.cleanup_expired_hijack("w").await.unwrap());
    for (key, want) in golden["cleanup"].as_object().unwrap() {
        if key == "unknown_worker" {
            continue;
        }
        let kit = lease_kit();
        let (_, wire) = kit.worker("w").await;
        let (_, seen) = kit.browser("w", Role::Admin).await;
        let (dashboard, rest) = match key.as_str() {
            "idle" => (None, None),
            "nothing_expired" => (Some(10.0), Some(10.0)),
            "dashboard_expired" => (Some(-1.0), None),
            "rest_expired" => (None, Some(-1.0)),
            "both_expired" => (Some(-1.0), Some(-1.0)),
            "dashboard_expired_rest_live" => (Some(-1.0), Some(10.0)),
            other => panic!("{other}"),
        };
        if let Some(offset) = dashboard {
            hold(&kit, &browser().0, Some(NOW + offset));
        }
        if let Some(offset) = rest {
            lend(&kit, NOW + offset);
        }
        wire.log_as("resume", &kit.log);
        seen.log_as("browser", &kit.log);
        kit.take_log();
        assert_eq!(
            kit.hub.cleanup_expired_hijack("w").await.unwrap(),
            want["changed"],
            "{key}"
        );
        assert_eq!(kit.take_log(), expected_log(&want["calls"]), "{key}");
        let st = kit.state("w");
        assert_eq!(st.hijack_owner.is_none(), want["owner_cleared"], "{key}");
        assert_eq!(
            st.hijack_session.is_none(),
            want["session_cleared"],
            "{key}"
        );
        let kinds: Vec<String> = st.events.iter().map(|e| kind(e)).collect();
        let expected: Vec<&str> = want["calls"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c.as_str().unwrap().strip_prefix("append_event:"))
            .collect();
        assert_eq!(kinds, expected, "{key}");
        if let Some(frame) = wire.frames().first() {
            // This one frame carries monotonic time, as in the reference.
            assert_eq!(
                Value::Object(frame.clone()),
                json!({"type": "control", "action": "resume", "owner": "lease-expired", "lease_s": 0, "ts": NOW})
            );
        }
        assert!(!kit.hub.cleanup_expired_hijack("w").await.unwrap());
    }
}

#[tokio::test]
async fn cleanup_without_a_worker_reports_no_change_and_prunes() {
    let kit = lease_kit();
    kit.edit("w", |st| st.hijack_session = Some(session("h1", NOW)));
    assert!(kit.hub.cleanup_expired_hijack("w").await.unwrap());
    assert!(!kit.take_log().iter().any(|l| l.starts_with("changed")));
    assert!(!kit.hub.registry().contains("w"));
}

#[tokio::test]
async fn dead_browsers_golden() {
    let golden = &golden("hub_lease")["dead_browsers"];
    assert!(!lease_kit()
        .hub
        .remove_dead_browsers("w", vec![browser().0])
        .await
        .unwrap());
    for (key, owner_dies, expires, rest) in [
        ("non_owner_died", false, 10.0, false),
        ("owner_died", true, 10.0, false),
        ("owner_died_rest_live", true, 10.0, true),
        ("owner_died_lease_expired", true, -10.0, false),
    ] {
        let want = &golden[key];
        let kit = lease_kit();
        let (_, wire) = kit.worker("w").await;
        let (owner, _) = kit.browser("w", Role::Admin).await;
        let (other, _) = kit.browser("w", Role::Viewer).await;
        hold(&kit, &owner, Some(NOW + expires));
        if rest {
            lend(&kit, NOW + 10.0);
        }
        wire.log_as("send_worker", &kit.log);
        kit.take_log();
        let dead = if owner_dies { &owner } else { &other };
        let got = kit
            .hub
            .remove_dead_browsers("w", vec![dead.clone(), browser().0])
            .await;
        assert_eq!(got.unwrap(), want["notified"], "{key}");
        let calls: Vec<String> = kit
            .take_log()
            .into_iter()
            .map(|c| {
                if c == "changed:false:-" {
                    "notify_hijack_changed".to_owned()
                } else {
                    c
                }
            })
            .collect();
        assert_eq!(json!(calls), want["calls"], "{key}");
        let st = kit.state("w");
        assert_eq!(st.browsers.len(), 1);
        assert!(!st.browsers.contains_key(dead));
        assert_eq!(st.hijack_owner.is_none(), want["owner_cleared"], "{key}");
        if let Some(frame) = wire.frames().first() {
            assert_eq!(frame["owner"], "dead-socket");
        }
    }
}

#[tokio::test]
async fn events_golden() {
    let golden = &golden("hub_lease")["events"];
    let kit = lease_kit();
    kit.hub.get_or_create("w");
    lend(&kit, NOW + 10.0);
    for _ in 0..7 {
        kit.hub.append_event("w", "x", Event::new());
    }
    let seqs =
        |e: &HijackEvents| json!(e.rows.iter().map(|r| r["seq"].clone()).collect::<Vec<_>>());
    let window = kit
        .hub
        .get_hijack_events_data("w", &session("h1", 1.0), 2, 3);
    assert_eq!(seqs(&window), golden["window_seqs"]);
    assert_eq!(window.latest_seq, golden["window_latest_seq"]);
    assert_eq!(window.min_event_seq, golden["window_min_event_seq"]);
    assert_eq!(window.fresh_expires, golden["window_fresh_expires"]);
    let all = kit
        .hub
        .get_hijack_events_data("w", &session("gone", 1005.0), 0, 100);
    assert_eq!(seqs(&all), golden["all_seqs"]);
    assert_eq!(all.fresh_expires, golden["stale_fresh_expires"]);
    let none = kit
        .hub
        .get_hijack_events_data("nope", &session("h1", 7.0), 0, 100);
    assert_eq!(
        none,
        HijackEvents {
            fresh_expires: 7.0,
            ..HijackEvents::default()
        }
    );
}

#[tokio::test]
async fn get_session_golden() {
    let kit = lease_kit();
    let (_, wire) = kit.worker("w").await;
    lend(&kit, NOW + 10.0);
    let hub = &kit.hub;
    assert_eq!(
        hub.get_rest_session("w", "h1")
            .await
            .unwrap()
            .unwrap()
            .hijack_id,
        "h1"
    );
    assert_eq!(hub.get_rest_session("w", "nope").await.unwrap(), None);
    assert_eq!(hub.get_rest_session("nope", "h1").await.unwrap(), None);
    kit.clock.set_monotonic(NOW + 10.0);
    assert_eq!(hub.get_rest_session("w", "h1").await.unwrap(), None);
    assert!(kit.state("w").hijack_session.is_none());
    assert_eq!(wire.frames().len(), 1);
}

#[tokio::test]
async fn hijack_ids_are_validated() {
    let kit = lease_kit();
    let (_, wire) = kit.worker("w").await;
    for bad in [String::new(), "x".repeat(129)] {
        let got = kit.hub.try_acquire_rest_hijack("w", request(&bad)).await;
        assert_eq!(got, Err(HijackDenied::InvalidHijackId));
    }
    assert_eq!(wire.raw().len(), 0);
    let longest = "x".repeat(128);
    let got = kit
        .hub
        .try_acquire_rest_hijack("w", request(&longest))
        .await;
    assert_eq!(got.unwrap().hijack_id, longest);
    kit.edit("w", |st| st.hijack_session = None);
    let absurd = RestHijackRequest {
        lease_s: i64::MAX,
        ..request("h")
    };
    let got = kit.hub.try_acquire_rest_hijack("w", absurd).await.unwrap();
    assert_eq!(got.lease_expires_at, NOW + 14_400.0);
}

#[tokio::test]
async fn ws_acquire_pauses_first() {
    let kit = lease_kit();
    let (_, wire) = kit.worker("w").await;
    let (ws, _) = kit.browser("w", Role::Admin).await;
    kit.take_log();
    kit.hub.acquire_ws_hijack_and_pause("w", &ws).await.unwrap();
    assert_eq!(
        Value::Object(wire.take()[0].clone()),
        json!({"type": "control", "action": "pause", "owner": "dashboard", "lease_s": 0, "ts": WALL})
    );
    assert!(kit.hub.is_current_dashboard_owner("w", &ws));
    assert_eq!(
        kit.take_log(),
        [r#"telemetry:hijack.acquired:{"hijack_type":"dashboard","lease_s":30}"#]
    );
    let again = kit.hub.acquire_ws_hijack_and_pause("w", &ws).await;
    assert_eq!(again, Err(HijackDenied::AlreadyHijacked));
    assert!(
        kit.hub
            .release_ws_hijack("w", &ws)
            .await
            .unwrap()
            .resume_sent
    );
    assert_eq!(wire.take()[0]["action"], "resume");
    assert!(!kit.hub.is_current_dashboard_owner("w", &ws));
    kit.hub.set_input_mode("w", InputMode::Open).await.unwrap();
    let open = kit.hub.acquire_ws_hijack_and_pause("w", &ws).await;
    assert_eq!(open, Err(HijackDenied::OpenMode));
}

#[tokio::test]
async fn a_browser_that_left_gets_no_lease() {
    let kit = lease_kit();
    let (_, wire) = kit.worker("w").await;
    let (ws, _) = browser();
    assert_eq!(
        kit.hub.try_acquire_ws_hijack("w", &ws).await,
        Err(HijackDenied::Cancelled)
    );
    let got = kit.hub.acquire_ws_hijack_and_pause("w", &ws).await;
    assert_eq!(got, Err(HijackDenied::Cancelled));
    let actions: Vec<_> = wire.frames().iter().map(|f| f["action"].clone()).collect();
    assert_eq!(actions, ["pause", "resume"]);
    assert!(!kit.hub.check_still_hijacked("w"));
}

#[tokio::test]
async fn a_tunnel_is_held_without_a_word_to_it() {
    let kit = lease_kit();
    let (conn, wire) = tunnel_worker();
    kit.hub.register_worker("w", &conn, true).await.unwrap();
    let (ws, _) = kit.browser("w", Role::Admin).await;
    let rest = kit.hub.try_acquire_rest_hijack("w", request("h")).await;
    assert!(rest.is_ok());
    let release = kit.hub.release_rest_hijack_and_resume("w", "h").await;
    assert!(release.unwrap().resume_sent);
    let dashboard = kit.hub.acquire_ws_hijack_and_pause("w", &ws).await;
    assert_eq!(dashboard, Ok(()));
    assert!(kit.hub.release_ws_hijack("w", &ws).await.unwrap().released);
    assert_eq!(wire.raw().len(), 0);
    assert!(kit.hub.has_worker_socket("w"));
}

/// A lease taken in the moment in which another worker takes the first one's
/// place holds for the one that is there afterwards.
#[tokio::test]
async fn whoever_comes_while_a_lease_is_taken_is_told_of_it() {
    for by_rest in [true, false] {
        let kit = lease_kit();
        let (_, first) = kit.worker("w").await;
        let (ws, _) = kit.browser("w", Role::Admin).await;
        let gate = first.stall();
        let hub = kit.hub.clone();
        let taking = blocked(async move {
            if by_rest {
                let taken = hub.try_acquire_rest_hijack("w", request("h")).await;
                taken.map(|_| ())
            } else {
                hub.acquire_ws_hijack_and_pause("w", &ws).await
            }
        })
        .await;
        let (conn, second) = worker();
        let hub = kit.hub.clone();
        let coming = blocked(async move { hub.register_worker("w", &conn, false).await }).await;
        assert_eq!(second.raw().len(), 0);
        gate.add_permits(1);
        assert_eq!(taking.await.unwrap(), Ok(()));
        assert!(!coming.await.unwrap().unwrap());

        assert!(kit.hub.check_still_hijacked("w"));
        for wire in [&first, &second] {
            let told = wire.frames();
            assert_eq!(told.len(), 1, "{told:?}");
            assert_eq!(told[0]["action"], "pause");
        }
        first.take();
        second.take();
        kit.hub.force_release_hijack("w").await.unwrap();
        assert_eq!(first.raw().len(), 0);
        assert_eq!(second.frames()[0]["action"], "resume");
    }
}

#[tokio::test]
async fn a_failed_pause_detaches_the_worker() {
    let kit = lease_kit();
    let (_, wire) = kit.worker("w").await;
    let (ws, _) = kit.browser("w", Role::Admin).await;
    wire.die();
    let got = kit.hub.acquire_ws_hijack_and_pause("w", &ws).await;
    assert_eq!(got, Err(HijackDenied::NoWorker));
    assert!(!kit.hub.has_worker_socket("w") && !kit.hub.check_still_hijacked("w"));
}

#[tokio::test]
async fn reclaim() {
    let kit = lease_kit();
    let (ws, _) = browser();
    assert_eq!(kit.hub.try_reclaim_hijack("w", &ws).await, Err(false));
    kit.worker("w").await;
    let (ws, _) = kit.browser("w", Role::Admin).await;
    assert_eq!(
        kit.hub.try_reclaim_hijack("w", &browser().0).await,
        Err(false)
    );
    kit.hub.try_reclaim_hijack("w", &ws).await.unwrap();
    assert_eq!(kit.state("w").hijack_owner_expires_at, Some(NOW + 30.0));
    let (other, _) = kit.browser("w", Role::Admin).await;
    assert_eq!(kit.hub.try_reclaim_hijack("w", &other).await, Err(true));
    kit.hub.force_release_hijack("w").await.unwrap();
    kit.hub.set_input_mode("w", InputMode::Open).await.unwrap();
    assert_eq!(kit.hub.try_reclaim_hijack("w", &ws).await, Err(false));
}

#[tokio::test]
async fn force_release() {
    let kit = lease_kit();
    assert!(!kit.hub.force_release_hijack("w").await.unwrap());
    let (_, wire) = kit.worker("w").await;
    let (ws, seen) = kit.browser("w", Role::Admin).await;
    assert!(!kit.hub.force_release_hijack("w").await.unwrap());
    for rest in [false, true] {
        if rest {
            lend(&kit, NOW + 10.0);
        } else {
            hold(&kit, &ws, None);
        }
        assert!(kit.hub.force_release_hijack("w").await.unwrap());
        let owner = if rest { "operator" } else { "server-forced" };
        assert_eq!(wire.take()[0]["owner"], owner);
        assert_eq!(seen.take()[0]["hijacked"], false);
        assert!(kit.take_log().contains(&"changed:false:-".to_owned()));
        assert!(!kit.hub.check_still_hijacked("w"));
    }
    // The hijack ends even when nobody can be told to run on.
    lend(&kit, NOW + 10.0);
    wire.die();
    assert!(kit.hub.force_release_hijack("w").await.unwrap());
}

#[tokio::test]
async fn input_mode() {
    let kit = lease_kit();
    let open = |kit: &Kit| {
        let hub = kit.hub.clone();
        async move { hub.set_input_mode("w", InputMode::Open).await }
    };
    assert_eq!(open(&kit).await, Err(InputModeDenied::NotFound));
    let (ws, seen) = kit.browser("w", Role::Admin).await;
    open(&kit).await.unwrap();
    assert_eq!(seen.types(), ["input_mode_changed", "hijack_state"]);
    let changed = &seen.take()[0];
    assert_eq!(
        (&changed["input_mode"], &changed["ts"]),
        (&json!("open"), &json!(WALL))
    );
    kit.hub
        .set_input_mode("w", InputMode::Hijack)
        .await
        .unwrap();
    hold(&kit, &ws, Some(NOW + 1.0));
    assert_eq!(open(&kit).await, Err(InputModeDenied::ActiveHijack));
    kit.hub
        .set_input_mode("w", InputMode::Hijack)
        .await
        .unwrap();
}
