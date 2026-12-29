// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Workers and browsers coming and going.

#![cfg(test)]
#![allow(clippy::float_cmp)] // manual clock values are exact

mod hub_kit;

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use hub_kit::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::*;
use serde_json::{json, Value};

/// Applies the `rest_expiry` and owner of a corpus case.
fn seize(kit: &Kit, case: &Value, owner: Option<&BrowserConn>) {
    kit.edit("w", |st| {
        st.hijack_session = case["rest_expiry"].as_f64().map(|at| session("h1", at));
        st.hijack_owner = owner.cloned();
        st.hijack_owner_expires_at = owner.map(|_| NOW + 60.0);
    });
}

fn stranger_if(case: &Value) -> Option<BrowserConn> {
    (case["has_owner"] == true).then(|| browser().0)
}

#[tokio::test]
async fn register_worker_golden() {
    for case in cases(&golden("hub_connection"), "registers") {
        let name = case["name"].as_str().unwrap();
        let kit = kit();
        if case["has_state"] == true {
            kit.worker("w").await;
            kit.hub
                .set_worker_hello("w", InputMode::Hijack, None)
                .await
                .unwrap();
            assert!(kit.hub.has_worker_hello("w"));
            seize(&kit, case, stranger_if(case).as_ref());
        }
        kit.take_log();
        let (conn, _) = worker();
        let was_hijacked = kit.hub.register_worker("w", &conn, false).await.unwrap();
        assert_eq!(was_hijacked, case["prev_was_hijacked"], "{name}");
        assert_eq!(
            kit.take_log(),
            [r#"telemetry:session.registered:{"session_type":"worker"}"#]
        );
        let st = kit.state("w");
        assert_eq!(
            st.hijack_session.is_none(),
            case["session_cleared"],
            "{name}"
        );
        let after = st.hijack_session.as_ref().map(|s| s.lease_expires_at);
        assert_eq!(after, case["session_after"].as_f64(), "{name}");
        assert_eq!(
            st.worker_ws.as_ref() == Some(&conn),
            case["worker_attached"],
            "{name}"
        );
        assert!(!kit.hub.has_worker_hello("w"), "{name}");
        // With a live REST lease the reference leaves a dashboard owner too,
        // which cannot arise: only one of them can be live.
        if case["session_cleared"] == true {
            assert_eq!(st.hijack_owner.is_none(), case["owner_cleared"], "{name}");
        }
    }
}

/// The newest connection stands, whatever the order they are registered in,
/// and each of the others is told so.
#[tokio::test]
async fn arrivals_golden() {
    let rows = cases(&golden("hub_connection"), "arrivals").to_vec();
    assert_eq!(rows.len(), 6);
    for case in &rows {
        let name = case["name"].as_str().unwrap();
        let kit = kit();
        let conns: BTreeMap<_, _> = ["a", "b", "c"].map(|id| (id, worker())).into();
        let places: Vec<_> = (0..4).map(|_| Arrival::now()).collect();
        let (mut refused, mut closed) = (Vec::new(), BTreeMap::new());
        for step in case["steps"].as_array().unwrap() {
            let id = step["connection"].as_str().unwrap();
            let conn = &conns[id].0;
            if step["action"] == "end" {
                let ended = kit.hub.deregister_worker("w", conn).await.unwrap();
                assert_eq!(ended, Some(false), "{name}");
                continue;
            }
            let place = usize::try_from(step["arrival"].as_u64().unwrap()).unwrap();
            let place = places[place];
            match kit.hub.register_arrived("w", conn, false, place).await {
                Ok(_) => {}
                Err(HubError::Rejected(refusal)) => {
                    refused.push(id);
                    closed.insert(
                        id,
                        json!([{"code": refusal.code, "reason": refusal.reason}]),
                    );
                }
                Err(error) => panic!("{name}: {error}"),
            }
        }
        assert_eq!(json!(refused), case["refused"], "{name}");
        let stands = &conns[case["stands"].as_str().unwrap()].0;
        assert!(kit.hub.is_active_worker("w", stands), "{name}");
        // Told in the background.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        for (id, (conn, wire)) in &conns {
            assert_eq!(
                kit.hub.is_replaced("w", conn),
                conn != stands,
                "{name}: {id}"
            );
            for (code, reason) in wire.closes() {
                let close = json!([{"code": code, "reason": reason}]);
                assert!(closed.insert(id, close).is_none(), "{name}: {id}");
            }
        }
        assert_eq!(json!(closed), case["closed"], "{name}");
    }
    assert!(!kit().hub.is_replaced("w", &worker().0), "by nobody");
}

#[tokio::test]
async fn worker_caps_golden() {
    for case in cases(&golden("hub_connection"), "worker_caps") {
        let name = case["name"].as_str().unwrap();
        let cap = usize::try_from(case["cap"].as_u64().unwrap()).unwrap();
        if cap == 0 {
            continue; // Not a setting: the smallest cap is 1.
        }
        let kit = kit_with(|c| c.max_workers = cap);
        for id in case["existing"].as_array().unwrap() {
            kit.hub.get_or_create(id.as_str().unwrap());
        }
        kit.take_log();
        let id = case["worker_id"].as_str().unwrap();
        let got = kit.hub.register_worker(id, &worker().0, false).await;
        assert_eq!(got.is_ok(), case["admitted"], "{name}");
        if let Err(error) = got {
            let HubError::Rejected(rejection) = error else {
                panic!("{error}")
            };
            assert_eq!(rejection.code, case["code"]);
            assert_eq!(rejection.reason, case["reason"]);
            assert_eq!(kit.take_log().len(), 0);
        }
        assert_eq!(
            json!(kit.hub.registry().keys()),
            case["workers_after"],
            "{name}"
        );
    }
}

#[tokio::test]
async fn principal_quota_golden() {
    for case in cases(&golden("hub_connection"), "principal_quotas") {
        let name = case["name"].as_str().unwrap();
        let count = |key: &str| usize::try_from(case[key].as_u64().unwrap()).unwrap();
        let (cap, current) = (count("cap"), count("current"));
        if cap == 0 {
            continue; // Not a setting: the smallest cap is 1.
        }
        let kit = kit_with(|c| c.max_connections_per_principal = cap);
        for _ in 0..current.min(cap) {
            let (ws, _) = browser_as(Some(principal("alice", &[])));
            kit.hub
                .register_browser("w", &ws, Role::Viewer, false)
                .await
                .unwrap();
        }
        let (ws, _) = browser_as(Some(principal("alice", &[])));
        let got = kit
            .hub
            .register_browser("w", &ws, Role::Viewer, false)
            .await;
        assert_eq!(got.is_ok(), case["admitted"], "{name}");
        if let Err(error) = got {
            assert_eq!(
                error,
                HubError::Rejected(WebSocketRejection::policy("too many connections"))
            );
            // Other subjects are not affected, and leaving makes room.
            let (bob, _) = browser_as(Some(principal("bob", &[])));
            kit.hub
                .register_browser("w", &bob, Role::Viewer, false)
                .await
                .unwrap();
            let one = kit
                .state("w")
                .browsers
                .into_keys()
                .find(|b| *b != bob)
                .unwrap();
            kit.hub
                .cleanup_browser_disconnect("w", &one, false)
                .await
                .unwrap();
            kit.hub
                .register_browser("w", &ws, Role::Viewer, false)
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn anonymous_browsers_are_exempt_from_the_quota() {
    let kit = kit_with(|c| c.max_connections_per_principal = 1);
    let kinds = [
        None,
        Some(principal("anonymous", &[])),
        Some(principal("", &[])),
        Some(PrincipalRef::Name("alice".to_owned())),
    ];
    for principal in kinds {
        for _ in 0..3 {
            let (ws, _) = browser_as(principal.clone());
            kit.hub
                .register_browser("w", &ws, Role::Viewer, false)
                .await
                .unwrap();
        }
    }
    assert_eq!(
        (kit.hub.browser_count("w"), kit.hub.browser_count_total()),
        (12, 12)
    );
}

/// Registering leaves no trace when it fails, however it fails.
#[tokio::test]
async fn failed_registration_is_undone() {
    let store = FlakyStore::new();
    let gate = Arc::new(ViewerGate::default());
    let kit = kit_with(|c| {
        c.max_connections_per_principal = 1;
        c.resume_store = Some(store.clone());
        c.output_policy_gate = Some(gate.clone());
    });
    let (ws, _) = browser_as(Some(principal("alice", &[])));
    let register = || {
        let (hub, ws) = (kit.hub.clone(), ws.clone());
        async move { hub.register_browser("w", &ws, Role::Viewer, true).await }
    };
    store.fail_create.store(true, Ordering::SeqCst);
    assert_eq!(
        register().await,
        Err(HubError::ResumeStore(ResumeStoreError(
            "disk full".to_owned()
        )))
    );
    assert!(kit.hub.registry().is_empty());
    store.fail_create.store(false, Ordering::SeqCst);

    kit.worker("w").await;
    kit.hub
        .update_last_snapshot("w", object(json!({"type": "snapshot", "screen": "secret"})));
    gate.broken.store(true, Ordering::SeqCst);
    assert!(matches!(register().await, Err(HubError::Policy(_))));
    assert_eq!(kit.hub.browser_count("w"), 0);
    gate.broken.store(false, Ordering::SeqCst);

    // A client that hangs up while the store is slow.
    let slow = Arc::new(tokio::sync::Semaphore::new(0));
    *store.stall_create.lock().unwrap() = Some(slow);
    let waiting = blocked(register()).await;
    waiting.abort();
    settle().await;
    *store.stall_create.lock().unwrap() = None;

    let got = register().await.unwrap();
    assert_eq!(got.initial_snapshot.unwrap()["screen"], "***");
    assert!(got.resume_token.is_some());
    assert_eq!(got.state, kit.hub.register_browser_state_snapshot("w", &ws));
}

#[tokio::test]
async fn disconnect_golden() {
    for case in cases(&golden("hub_connection"), "disconnects") {
        let name = case["name"].as_str().unwrap();
        let kit = kit();
        let (_, wire) = kit.worker("w").await;
        let (ws, _) = kit.browser("w", Role::Admin).await;
        seize(&kit, case, (case["is_owner"] == true).then_some(&ws));
        kit.take_log();
        let owned = case["owned_hijack"].as_bool().unwrap();
        let got = kit
            .hub
            .cleanup_browser_disconnect("w", &ws, owned)
            .await
            .unwrap();
        assert_eq!(got.was_owner, case["was_owner"], "{name}");
        assert_eq!(got.rest_still_active, case["rest_still_active"], "{name}");
        assert_eq!(
            got.resume_without_owner, case["resume_without_owner"],
            "{name}"
        );
        assert_eq!(kit.hub.browser_count("w"), case["browsers_left"], "{name}");
        let resumed = (got.was_owner && !got.rest_still_active) || got.resume_without_owner;
        assert_eq!(got.resume_sent, resumed, "{name}");
        assert_eq!(
            wire.of_type("control").len(),
            usize::from(resumed),
            "{name}"
        );
        let log = kit.take_log();
        assert_eq!(
            log.contains(&"changed:false:-".to_owned()),
            resumed,
            "{name}"
        );
        assert_eq!(
            log.last().unwrap(),
            r#"telemetry:session.disconnected:{"session_type":"browser"}"#
        );
        assert!(
            !kit.hub.check_still_hijacked("w") || !case["rest_expiry"].is_null(),
            "{name}"
        );
        let again = kit
            .hub
            .cleanup_browser_disconnect("w", &ws, false)
            .await
            .unwrap();
        assert_eq!(again, BrowserDisconnect::default());
    }
}

#[tokio::test]
async fn resume_scan_golden() {
    for case in cases(&golden("hub_connection"), "resume_scans") {
        let kit = kit();
        kit.worker("w").await;
        let (ws, _) = kit.browser("w", Role::Admin).await;
        kit.edit("w", |st| {
            for event in case["events"].as_array().unwrap() {
                let event = event
                    .as_str()
                    .map_or_else(Event::new, |t| object(json!({"type": t})));
                st.events.push_back(Arc::new(event));
            }
        });
        let got = kit
            .hub
            .cleanup_browser_disconnect("w", &ws, true)
            .await
            .unwrap();
        assert_eq!(
            got.resume_without_owner, case["resume_needed"],
            "{}",
            case["name"]
        );
    }
}

#[tokio::test]
async fn the_last_browser_leaving_is_reported() {
    let seen: Log = Log::default();
    let log = Arc::clone(&seen);
    let kit = kit_with(|c| {
        c.on_worker_empty = Some(Arc::new(move |worker| {
            log.lock().unwrap().push(worker);
            Box::pin(async {})
        }));
    });
    let (a, _) = kit.browser("w", Role::Viewer).await;
    let (b, _) = kit.browser("w", Role::Viewer).await;
    kit.hub
        .cleanup_browser_disconnect("w", &a, false)
        .await
        .unwrap();
    assert!(seen.lock().unwrap().is_empty());
    kit.hub
        .cleanup_browser_disconnect("w", &b, false)
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), ["w"]);
}

#[tokio::test]
async fn hello_golden() {
    for case in cases(&golden("hub_connection"), "hellos") {
        let name = case["name"].as_str().unwrap();
        let kit = kit();
        if case["exists"] == true {
            kit.worker("w").await;
            seize(&kit, case, stranger_if(case).as_ref());
        }
        let mode = parse_input_mode(case["mode"].as_str().unwrap()).unwrap();
        let got = kit
            .hub
            .set_worker_hello("w", mode, case["version"].as_i64())
            .await
            .unwrap();
        assert_eq!(got, case["applied"], "{name}");
        if case["exists"] == true {
            let st = kit.state("w");
            assert_eq!(st.input_mode.as_str(), case["input_mode_after"], "{name}");
            assert_eq!(
                st.protocol_version,
                case["protocol_version_after"].as_i64(),
                "{name}"
            );
            assert!(kit.hub.has_worker_hello("w"));
        } else {
            assert!(!kit.hub.has_worker_hello("w"));
        }
    }
}

#[tokio::test]
async fn a_hello_cannot_undo_a_decision() {
    let kit = kit();
    let hello = |mode| {
        let hub = kit.hub.clone();
        async move { hub.set_worker_hello("w", mode, None).await.unwrap() }
    };
    kit.worker("w").await;
    assert!(hello(InputMode::Open).await, "nobody has decided yet");
    kit.hub
        .set_input_mode("w", InputMode::Hijack)
        .await
        .unwrap();
    for _ in 0..3 {
        kit.worker("w").await;
        assert!(!hello(InputMode::Open).await);
        assert_eq!(kit.state("w").input_mode, InputMode::Hijack);
    }
    kit.hub.set_input_mode("w", InputMode::Open).await.unwrap();
    assert!(
        hello(InputMode::Open).await,
        "agreeing with a decided open is no downgrade"
    );
    assert!(hello(InputMode::Hijack).await, "a worker may always raise");
    assert!(
        hello(InputMode::Open).await,
        "the mode it lowers is its own"
    );
}

#[tokio::test]
async fn deregister_golden() {
    for case in cases(&golden("hub_connection"), "deregisters") {
        let name = case["name"].as_str().unwrap();
        let bus = Arc::new(EventBus::new(EventBusOptions::default()));
        let kit = kit_with(|c| c.event_bus = Some(Arc::clone(&bus)));
        let (conn, _) = kit.worker("w").await;
        seize(&kit, case, stranger_if(case).as_ref());
        let watching = bus.watch("w", None, None).unwrap();
        let other = worker().0;
        let conn = if case["same_socket"] == true {
            &conn
        } else {
            &other
        };
        assert_eq!(kit.hub.is_active_worker("w", conn), case["same_socket"]);
        let got = kit.hub.deregister_worker("w", conn).await.unwrap();
        assert_eq!(got.is_some(), case["should_broadcast"], "{name}");
        assert_eq!(got.unwrap_or(false), case["was_hijacked"], "{name}");
        let st = kit.state("w");
        assert_eq!(st.worker_ws.is_none(), case["worker_cleared"], "{name}");
        assert_eq!(
            st.hijack_session.is_none(),
            case["session_cleared"],
            "{name}"
        );
        assert_eq!(st.hijack_owner.is_none(), case["owner_cleared"], "{name}");
        assert_eq!(
            watching.try_recv() == Some(Delivery::Closed),
            got.is_some(),
            "{name}"
        );
    }
    assert_eq!(
        kit().hub.deregister_worker("w", &worker().0).await,
        Ok(None)
    );
}

#[tokio::test]
async fn disconnect_worker() {
    let kit = kit();
    assert!(!kit.hub.disconnect_worker("w").await.unwrap());
    let (_, wire) = kit.worker("w").await;
    let (ws, seen) = kit.browser("w", Role::Admin).await;
    wire.die(); // its close fails as well
    assert!(kit.hub.disconnect_worker("w").await.unwrap());
    assert_eq!(wire.closes(), [(1000, String::new())]);
    assert_eq!(seen.types(), ["worker_disconnected"]);
    assert!(!kit.hub.has_worker_socket("w") && kit.hub.registry().contains("w"));
    kit.worker("w").await;
    kit.hub.try_acquire_ws_hijack("w", &ws).await.unwrap();
    kit.take_log();
    seen.take();
    assert!(kit.hub.disconnect_worker("w").await.unwrap());
    assert_eq!(seen.types(), ["worker_disconnected", "hijack_state"]);
    assert_eq!(kit.take_log(), ["changed:false:-"]);
    kit.hub
        .cleanup_browser_disconnect("w", &ws, false)
        .await
        .unwrap();
    kit.worker("w").await;
    assert!(kit.hub.disconnect_worker("w").await.unwrap());
    assert!(!kit.hub.registry().contains("w"));
}

#[tokio::test]
async fn roles_counts_and_idleness() {
    let kit = kit();
    let (ws, _) = kit.browser("w", Role::Viewer).await;
    assert_eq!(
        kit.hub.get_worker_browser_role("w", &ws),
        Some(Role::Viewer)
    );
    kit.hub.set_browser_role("w", &ws, Role::Admin);
    kit.hub.set_browser_role("w", &browser().0, Role::Admin);
    kit.hub.set_browser_role("nope", &ws, Role::Viewer);
    assert_eq!(kit.hub.get_worker_browser_role("w", &ws), Some(Role::Admin));
    assert_eq!(kit.hub.get_worker_browser_role("w", &browser().0), None);
    assert_eq!(
        (kit.hub.browser_count("w"), kit.hub.browser_count("nope")),
        (1, 0)
    );
    kit.hub.prune_if_idle("w");
    assert!(kit.hub.registry().contains("w"));

    let (conn, _) = kit.worker("b").await;
    kit.worker("a").await;
    kit.clock.set_monotonic(NOW + 10.0);
    assert_eq!(kit.hub.get_idle_candidates(10.0).len(), 0);
    let idle = [("a".to_owned(), NOW), ("b".to_owned(), NOW)];
    assert_eq!(kit.hub.get_idle_candidates(9.0), idle);
    kit.hub.prune_if_idle("b");
    assert!(kit.hub.registry().contains("b"));
    kit.hub.deregister_worker("b", &conn).await.unwrap();
    kit.hub.prune_if_idle("b");
    kit.hub.prune_if_idle("nope");
    assert!(!kit.hub.registry().contains("b"));
}

#[tokio::test]
async fn close_browsers_where() {
    let kit = kit();
    let (_, viewer) = kit.browser("w", Role::Viewer).await;
    let (_, admin) = kit.browser("w", Role::Admin).await;
    let viewers = |_: &BrowserConn, role| role == Role::Viewer;
    assert_eq!(
        kit.hub
            .close_browsers_where("w", viewers, 4003, "revoked")
            .await,
        1
    );
    assert_eq!(viewer.closes(), [(4003, "revoked".to_owned())]);
    assert_eq!(admin.closes().len(), 0);
    assert_eq!(
        kit.hub
            .close_browsers_where("nope", |_, _| true, 1, "")
            .await,
        0
    );
}

fn resuming() -> (Kit, Arc<FlakyStore>) {
    let store = FlakyStore::new();
    let kit = kit_with(|c| c.resume_store = Some(store.clone()));
    (kit, store)
}

async fn owns(store: &FlakyStore, token: &str) -> bool {
    store.get(token).await.unwrap().unwrap().was_hijack_owner
}

#[tokio::test]
async fn a_resuming_browser_waits_for_the_old_socket() {
    let (kit, store) = resuming();
    kit.worker("w").await;
    let (ws, _) = browser();
    let registered = kit
        .hub
        .register_browser("w", &ws, Role::Admin, false)
        .await
        .unwrap();
    let token = registered.resume_token.unwrap();
    kit.hub.try_acquire_ws_hijack("w", &ws).await.unwrap();
    assert!(!owns(&store, &token).await);
    assert!(kit.hub.wait_resume_token_ready("unknown", None).await);
    assert!(kit.hub.wait_resume_token_ready(&token, Some(&ws)).await);

    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *store.stall_mark.lock().unwrap() = Some(Arc::clone(&gate));
    let (hub, wanted) = (kit.hub.clone(), token.clone());
    let resuming = blocked(async move {
        hub.wait_resume_token_ready(&wanted, Some(&browser().0))
            .await
    })
    .await;
    let hub = kit.hub.clone();
    let leaving =
        blocked(async move { hub.cleanup_browser_disconnect("w", &ws, true).await }).await;
    assert!(!resuming.is_finished());
    gate.add_permits(1);
    assert!(resuming.await.unwrap());
    assert!(owns(&store, &token).await);
    leaving.await.unwrap().unwrap();
    assert!(kit.hub.wait_resume_token_ready(&token, None).await);
}

#[tokio::test(start_paused = true)]
async fn waiting_for_the_old_socket_gives_up() {
    let (kit, store) = resuming();
    let (ws, _) = browser();
    let registered = kit
        .hub
        .register_browser("w", &ws, Role::Admin, false)
        .await
        .unwrap();
    let token = registered.resume_token.unwrap();
    assert!(!kit.hub.wait_resume_token_ready(&token, None).await);
    // A store that cannot take the mark does not keep the token locked.
    store.fail_mark.store(true, Ordering::SeqCst);
    kit.hub
        .cleanup_browser_disconnect("w", &ws, true)
        .await
        .unwrap();
    assert!(kit.hub.wait_resume_token_ready(&token, None).await);
    assert!(!owns(&store, &token).await);
}

#[tokio::test]
async fn replacing_a_resume_token_revokes_the_old() {
    let (kit, store) = resuming();
    let (ws, _) = browser();
    let registered = kit
        .hub
        .register_browser("w", &ws, Role::Admin, false)
        .await
        .unwrap();
    let old = registered.resume_token.unwrap();
    let new = store.create("w", Role::Admin, 10.0, None).await.unwrap();
    kit.hub
        .replace_browser_resume_token(&browser().0, "x")
        .await
        .unwrap();
    kit.hub
        .replace_browser_resume_token(&ws, &new)
        .await
        .unwrap();
    kit.hub
        .replace_browser_resume_token(&ws, &new)
        .await
        .unwrap();
    assert!(store.get(&old).await.unwrap().is_none());
    assert!(kit.hub.wait_resume_token_ready(&old, None).await);
    assert!(kit.hub.wait_resume_token_ready(&new, Some(&ws)).await);
    kit.hub
        .cleanup_browser_disconnect("w", &ws, true)
        .await
        .unwrap();
    assert!(owns(&store, &new).await);
}

/// Every transition of a worker waits for input that is on its way to it, and
/// gives up after five seconds.
#[tokio::test(start_paused = true)]
async fn transitions_wait_for_input_on_its_way() {
    let ops: [fn(TermHub, BrowserConn) -> futures_util::future::BoxFuture<'static, bool>; 13] = [
        |h, _| Box::pin(async move { h.register_worker("w", &worker().0, false).await.is_ok() }),
        |h, _| {
            Box::pin(async move {
                h.set_worker_hello("w", InputMode::Hijack, None)
                    .await
                    .is_ok()
            })
        },
        |h, _| Box::pin(async move { h.set_input_mode("w", InputMode::Hijack).await.is_ok() }),
        |h, _| Box::pin(async move { h.disconnect_worker("w").await.is_ok() }),
        |h, _| Box::pin(async move { h.force_release_hijack("w").await.is_ok() }),
        |h, b| Box::pin(async move { h.release_ws_hijack("w", &b).await.is_ok() }),
        |h, b| Box::pin(async move { h.cleanup_browser_disconnect("w", &b, true).await.is_ok() }),
        |h, b| Box::pin(async move { h.remove_dead_browsers("w", vec![b]).await.is_ok() }),
        |h, b| {
            Box::pin(async move {
                h.try_acquire_ws_hijack("w", &b).await != Err(HijackDenied::Cancelled)
            })
        },
        |h, b| {
            Box::pin(async move {
                h.acquire_ws_hijack_and_pause("w", &b).await != Err(HijackDenied::Cancelled)
            })
        },
        |h, b| Box::pin(async move { h.try_reclaim_hijack("w", &b).await == Err(true) }),
        |h, _| {
            Box::pin(async move {
                h.deregister_worker("w", &h.registry().get("w").unwrap().worker_ws.unwrap())
                    .await
                    .is_ok()
            })
        },
        |h, b| {
            Box::pin(async move {
                let msg = object(json!({"type": "input", "data": "second"}));
                h.send_browser_owned_input("w", &b, None, &msg)
                    .await
                    .is_ok()
            })
        },
    ];
    for (index, op) in ops.into_iter().enumerate() {
        for in_time in [true, false] {
            let kit = kit();
            let (_, wire) = kit.worker("w").await;
            let (ws, _) = kit.browser("w", Role::Admin).await;
            kit.hub.try_acquire_ws_hijack("w", &ws).await.unwrap();
            // Longer than any send may take, so that the wait ends first.
            let (gate, sending) = kit.stuck_input("w", &ws, &wire).await;
            let waiting = blocked(op(kit.hub.clone(), ws.clone())).await;
            if in_time {
                wire.unblock();
                gate.add_permits(1);
                assert!(waiting.await.unwrap(), "{index}");
                assert!(sending.await.unwrap(), "{index}");
                assert_eq!(wire.raw()[0], "stuck", "{index}");
            } else {
                // Both time out in the same instant; the input failed.
                assert!(!sending.await.unwrap(), "{index}");
                waiting.await.unwrap();
            }
        }
    }
}

/// A client that hangs up while its hijack is being acquired does not leave the
/// worker paused: the acquire finishes, and the lease expires as any other.
#[tokio::test]
async fn a_dropped_acquire_finishes() {
    let kit = kit();
    let (_, wire) = kit.worker("w").await;
    let (ws, _) = kit.browser("w", Role::Admin).await;
    let gate = wire.stall();
    let (hub, holder) = (kit.hub.clone(), ws.clone());
    let acquiring =
        blocked(async move { hub.acquire_ws_hijack_and_pause("w", &holder).await }).await;
    assert_eq!(
        kit.hub.try_acquire_ws_hijack("w", &ws).await,
        Err(HijackDenied::AlreadyHijacked)
    );
    assert_eq!(kit.hub.browser_input_fence("w", &ws), None);
    acquiring.abort();
    wire.unblock();
    gate.add_permits(1);
    settle().await;
    assert!(kit.hub.is_current_dashboard_owner("w", &ws));
}
