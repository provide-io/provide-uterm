// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who may type, and input that is delivered only to its owner.

#![cfg(test)]
#![allow(clippy::float_cmp)] // manual clock values are exact

mod hub_kit;

use hub_kit::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::*;
use serde_json::json;

fn lease_kit() -> Kit {
    kit_with(|c| c.dashboard_hijack_lease_s = 30)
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

fn input(data: &str) -> Event {
    object(json!({"type": "input", "data": data}))
}

#[tokio::test]
async fn input_golden() {
    let golden = &golden("hub_lease")["input"];
    let kit = lease_kit();
    let hub = &kit.hub;
    let (ws, _) = kit.browser("w", Role::Viewer).await;
    assert!(!hub.is_input_open_mode("nope") && !hub.check_still_hijacked("nope"));
    assert!(!hub.prepare_browser_input("nope", &ws));
    let check = |key: &str, mode, role, owner: Option<&BrowserConn>, who: &BrowserConn| {
        kit.edit("w", |st| {
            st.input_mode = mode;
            st.browsers.insert(ws.clone(), role);
            st.hijack_owner = owner.cloned();
            st.hijack_owner_expires_at = owner.map(|_| NOW + 1.0);
        });
        assert_eq!(hub.is_input_open_mode("w"), mode == InputMode::Open);
        assert_eq!(hub.check_still_hijacked("w"), owner.is_some());
        assert_eq!(
            hub.prepare_browser_input("w", who),
            golden[key]["allowed"],
            "{key}"
        );
        let expires = kit.state("w").hijack_owner_expires_at;
        assert_eq!(expires, golden[key]["owner_expires_at"].as_f64(), "{key}");
    };
    let other = browser().0;
    check(
        "hijack_mode_owner",
        InputMode::Hijack,
        Role::Viewer,
        Some(&ws),
        &ws,
    );
    check(
        "hijack_mode_not_owner",
        InputMode::Hijack,
        Role::Admin,
        Some(&other),
        &ws,
    );
    check("open_mode_viewer", InputMode::Open, Role::Viewer, None, &ws);
    check(
        "open_mode_operator",
        InputMode::Open,
        Role::Operator,
        None,
        &ws,
    );
    check("open_mode_admin", InputMode::Open, Role::Admin, None, &ws);
    check(
        "open_mode_unknown_role",
        InputMode::Open,
        Role::Admin,
        None,
        &other,
    );
}

#[tokio::test]
async fn owned_input() {
    let kit = lease_kit();
    let hub = &kit.hub;
    let (stranger, _) = browser();
    let send = |ws: &BrowserConn, generation| {
        let ws = ws.clone();
        async move {
            hub.send_browser_owned_input("w", &ws, generation, &input("ls"))
                .await
        }
    };
    assert_eq!(send(&stranger, None).await, Err(OwnedInputDenied::NotOwner));
    let rest = hub.send_rest_owned_input("w", "h1", &input("ls")).await;
    assert_eq!(rest, Err(OwnedInputDenied::InvalidHijack));
    let (ws, _) = kit.browser("w", Role::Admin).await;
    hold(&kit, &ws, Some(NOW + 1.0));
    assert_eq!(send(&ws, None).await, Err(OwnedInputDenied::NoWorker));
    let (_, wire) = kit.worker("w").await;
    assert_eq!(send(&ws, None).await, Err(OwnedInputDenied::NotOwner));
    hub.try_acquire_ws_hijack("w", &ws).await.unwrap();
    assert_eq!(send(&stranger, None).await, Err(OwnedInputDenied::NotOwner));
    kit.clock.set_monotonic(NOW + 20.0);
    let generation = hub.browser_input_fence("w", &ws).unwrap();
    assert_eq!(kit.state("w").hijack_owner_expires_at, Some(NOW + 50.0));
    send(&ws, Some(generation)).await.unwrap();
    assert_eq!(wire.raw(), ["ls"]);
    assert_eq!(kit.state("w").last_activity_at, NOW + 20.0);
    // The same browser taking the session anew is a new owner.
    hub.try_release_ws_hijack("w", &ws).await.unwrap();
    hub.try_acquire_ws_hijack("w", &ws).await.unwrap();
    assert_eq!(
        send(&ws, Some(generation)).await,
        Err(OwnedInputDenied::NotOwner)
    );
    assert_eq!(hub.browser_input_fence("w", &stranger), None);
    assert_eq!(hub.browser_input_fence("nope", &ws), None);
    kit.clock.set_monotonic(NOW + 500.0);
    assert_eq!(hub.browser_input_fence("w", &ws), None);
    assert_eq!(send(&ws, None).await, Err(OwnedInputDenied::NotOwner));
    wire.die();
    lend(&kit, NOW + 600.0);
    let rest = hub.send_rest_owned_input("w", "h1", &input("ls")).await;
    assert_eq!(rest, Err(OwnedInputDenied::SendFailed));
    assert!(!hub.has_worker_socket("w"));
}

#[tokio::test]
async fn rest_input() {
    let kit = lease_kit();
    let (conn, wire) = tunnel_worker();
    kit.hub.register_worker("w", &conn, true).await.unwrap();
    lend(&kit, NOW + 10.0);
    let send = |id: &'static str, msg: Event| {
        let hub = kit.hub.clone();
        async move { hub.send_rest_owned_input("w", id, &msg).await }
    };
    assert_eq!(send("h1", input("ls")).await, Ok(NOW + 10.0));
    assert_eq!(wire.raw(), ["input:ls"]);
    assert_eq!(
        send("nope", input("x")).await,
        Err(OwnedInputDenied::InvalidHijack)
    );
    let control = object(json!({"type": "control", "action": "step"}));
    assert_eq!(
        send("h1", control).await,
        Err(OwnedInputDenied::Unsupported)
    );
    kit.clock.set_monotonic(NOW + 10.0);
    assert_eq!(
        send("h1", input("x")).await,
        Err(OwnedInputDenied::InvalidHijack)
    );
}

/// Whoever is about to hold the session ends open typing already, though the
/// worker opens the session meanwhile.
#[tokio::test]
async fn no_fence_while_the_session_is_being_taken() {
    let kit = lease_kit();
    let (_, wire) = kit.worker("w").await;
    let (ws, _) = kit.browser("w", Role::Operator).await;
    let gate = wire.stall();
    let hub = kit.hub.clone();
    let taking = blocked(async move {
        let request = RestHijackRequest {
            owner: "op".to_owned(),
            lease_s: 90,
            hijack_id: "h1".to_owned(),
            acquired_by: None,
        };
        hub.try_acquire_rest_hijack("w", request).await
    })
    .await;
    kit.edit("w", |st| st.input_mode = InputMode::Open);
    assert_eq!(kit.hub.browser_input_fence("w", &ws), None);
    gate.add_permits(9);
    taking.await.unwrap().unwrap();
    assert!(kit.hub.browser_input_fence("w", &ws).is_some());
}
