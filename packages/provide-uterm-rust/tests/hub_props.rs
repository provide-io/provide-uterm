// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the lease, approval and role rules under arbitrary histories.

#![cfg(test)]

mod hub_kit;

use std::collections::HashMap;

use hub_kit::*;
use proptest::prelude::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::*;
use serde_json::json;

const ROLES: [Role; 3] = [Role::Viewer, Role::Operator, Role::Admin];

#[derive(Debug, Clone)]
enum Op {
    AcquireRest(usize, i64),
    AcquireWs(usize, bool),
    Reclaim(usize),
    Extend(usize, i64),
    Touch(usize),
    ReleaseRest(usize),
    ReleaseWs(usize),
    Force,
    Sweep,
    Mode(bool),
    Leave(usize),
    Reconnect,
    Pass(f64),
}

fn op() -> impl Strategy<Value = Op> {
    let who = 0..3_usize;
    prop_oneof![
        3 => (who.clone(), any::<i64>().prop_map(|s| s % 100)).prop_map(|(h, s)| Op::AcquireRest(h, s)),
        3 => (who.clone(), any::<bool>()).prop_map(|(b, p)| Op::AcquireWs(b, p)),
        1 => who.clone().prop_map(Op::Reclaim),
        2 => (who.clone(), any::<i64>()).prop_map(|(h, s)| Op::Extend(h, s)),
        2 => who.clone().prop_map(Op::Touch),
        2 => who.clone().prop_map(Op::ReleaseRest),
        2 => who.clone().prop_map(Op::ReleaseWs),
        1 => Just(Op::Force),
        1 => Just(Op::Sweep),
        1 => any::<bool>().prop_map(Op::Mode),
        1 => who.prop_map(Op::Leave),
        1 => Just(Op::Reconnect),
        3 => (0.0..60.0_f64).prop_map(Op::Pass),
    ]
}

/// Who holds the session, if anyone. Panics if two do.
fn holder(st: &WorkerTermState, now: f64) -> Option<String> {
    let rest = st.has_valid_rest_lease(now);
    let dashboard = st.is_dashboard_hijack_active(now);
    assert!(!(rest && dashboard), "two owners");
    assert_eq!(st.is_hijacked(now), rest || dashboard);
    if rest {
        st.hijack_session.as_ref().map(|s| s.hijack_id.clone())
    } else if dashboard {
        st.hijack_owner.as_ref().map(|ws| format!("{ws:?}"))
    } else {
        None
    }
}

async fn run_leases(ops: Vec<Op>) {
    let kit = kit();
    kit.worker("w").await;
    let hub = &kit.hub;
    let mut browsers = Vec::new();
    for role in ROLES {
        browsers.push((kit.browser("w", role).await.0, role));
    }
    let mut now = NOW;
    for (step, op) in ops.into_iter().enumerate() {
        let before = kit.state("w");
        let held = holder(&before, now);
        let id = |n: usize| format!("h{n}");
        let mut granted = false;
        match op {
            Op::AcquireRest(n, lease_s) => {
                let request = RestHijackRequest {
                    owner: "op".to_owned(),
                    lease_s,
                    hijack_id: format!("h{n}"),
                    acquired_by: None,
                };
                granted = hub.try_acquire_rest_hijack("w", request).await.is_ok();
                assert!(!(granted && before.input_mode == InputMode::Open));
            }
            Op::AcquireWs(n, true) => {
                granted = hub
                    .acquire_ws_hijack_and_pause("w", &browsers[n].0)
                    .await
                    .is_ok();
            }
            Op::AcquireWs(n, false) => {
                granted = hub.try_acquire_ws_hijack("w", &browsers[n].0).await.is_ok();
            }
            Op::Reclaim(n) => granted = hub.try_reclaim_hijack("w", &browsers[n].0).await.is_ok(),
            Op::Extend(n, lease_s) => {
                let extended = hub.extend_hijack_lease("w", &id(n), "op", lease_s);
                assert_eq!(extended.is_some(), held.as_ref() == Some(&id(n)));
                assert!(extended.is_none_or(|at| at > now && at <= now + 14_400.0));
            }
            Op::Touch(n) => {
                let ws = &browsers[n].0;
                let extended = hub.touch_if_owner("w", ws);
                assert_eq!(extended.is_some(), held == Some(format!("{ws:?}")));
            }
            Op::ReleaseRest(n) => {
                let first = hub.release_rest_hijack("w", &id(n)).await.unwrap();
                assert!(first.released || held.as_ref() != Some(&id(n)));
                let second = hub.release_rest_hijack("w", &id(n)).await.unwrap();
                assert!(!second.released);
            }
            Op::ReleaseWs(n) => {
                let ws = &browsers[n].0;
                let first = hub.release_ws_hijack("w", ws).await.unwrap();
                assert_eq!(first.released, held == Some(format!("{ws:?}")));
                assert!(!hub.release_ws_hijack("w", ws).await.unwrap().released);
            }
            Op::Force => {
                hub.force_release_hijack("w").await.unwrap();
                assert!(!hub.check_still_hijacked("w"));
            }
            Op::Sweep => {
                hub.cleanup_expired_hijack("w").await.unwrap();
                assert_eq!(holder(&kit.state("w"), now), held, "only lapsed leases go");
                assert_eq!(
                    compute_lease_expirations(&kit.state("w"), now),
                    (false, false)
                );
            }
            Op::Mode(open) => {
                let mode = if open {
                    InputMode::Open
                } else {
                    InputMode::Hijack
                };
                let changed = hub.set_input_mode("w", mode).await;
                assert_eq!(changed.is_err(), open && held.is_some());
            }
            Op::Leave(n) => {
                let (ws, role) = browsers[n].clone();
                hub.cleanup_browser_disconnect("w", &ws, false)
                    .await
                    .unwrap();
                assert!(!hub.is_current_dashboard_owner("w", &ws));
                browsers[n] = (kit.browser("w", role).await.0, role);
            }
            Op::Reconnect => {
                let rest = before.has_valid_rest_lease(now);
                hub.register_worker("w", &worker().0, false).await.unwrap();
                assert_eq!(holder(&kit.state("w"), now), held.clone().filter(|_| rest));
            }
            Op::Pass(seconds) => {
                now += seconds;
                kit.clock.set_monotonic(now);
            }
        }
        let after = kit.state("w");
        let holds = holder(&after, now);
        if granted {
            assert!(held.is_none(), "step {step}: taken from its holder");
            assert_ne!(before.ownership_generation, after.ownership_generation);
        } else {
            // Without a grant a lease can only stay or end, never come back.
            assert!(holds.is_none() || holds == held, "step {step}");
        }
        for (ws, role) in &browsers {
            let allowed = match after.input_mode {
                InputMode::Open => *role != Role::Viewer,
                InputMode::Hijack => holds == Some(format!("{ws:?}")),
            };
            assert_eq!(hub.browser_input_fence("w", ws).is_some(), allowed);
        }
    }
}

#[derive(Debug, Clone)]
enum Decision {
    Add(u8, f64),
    Claim(u8, u64, bool),
    Finalize(u8, u64, bool),
    Sweep,
    Pass(f64),
}

fn decision() -> impl Strategy<Value = Decision> {
    let (id, revision) = (0..4_u8, 0..12_u64);
    prop_oneof![
        3 => (id.clone(), -10.0..5000.0_f64).prop_map(|(i, t)| Decision::Add(i, t)),
        3 => (id.clone(), revision.clone(), any::<bool>()).prop_map(|(i, r, a)| Decision::Claim(i, r, a)),
        2 => (id, revision, any::<bool>()).prop_map(|(i, r, a)| Decision::Finalize(i, r, a)),
        1 => Just(Decision::Sweep),
        2 => (0.0..4000.0_f64).prop_map(Decision::Pass),
    ]
}

fn may_become(from: ApprovalStatus, to: ApprovalStatus) -> bool {
    use ApprovalStatus::{Approved, Pending, Refused, Rejected, Resolving, Timeout};
    from == to
        || matches!(
            (from, to),
            (Pending, Resolving | Rejected | Timeout) | (Resolving, Approved | Refused)
        )
}

proptest! {
    #[test]
    fn at_most_one_owner(ops in prop::collection::vec(op(), 1..40)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(run_leases(ops));
    }

    /// Each request is claimed at most once, never late, and its status only
    /// moves forward.
    #[test]
    fn approvals_are_decided_once(steps in prop::collection::vec(decision(), 1..60)) {
        let clock = std::sync::Arc::new(ManualClock::new(0.0));
        let store = InMemoryApprovalStore::new(clock.clone());
        let mut now = 0.0;
        let mut known: HashMap<u64, ApprovalStatus> = HashMap::new();
        let mut claimed = std::collections::HashSet::new();
        let mut expired = std::collections::HashSet::new();
        for step in steps {
            let mut notices = Vec::new();
            match step {
                Decision::Add(id, ttl) => {
                    let taken = store.get(&id.to_string()).is_some();
                    let added = store.add(ApprovalRequest {
                        id: id.to_string(), worker_id: String::new(), submitter_id: String::new(), submitter_tenant_id: None,
                        command: String::new(), status: ApprovalStatus::Pending, created_at: now,
                        expires_at: now + ttl, group_id: None, is_fanout: false, worker_ids: Vec::new(), revision: 0,
                        origin_browser: None, origin_generation: None,
                    });
                    prop_assert_eq!(added.is_err(), taken);
                    if let Ok(revision) = added {
                        prop_assert!(known.insert(revision, ApprovalStatus::Pending).is_none());
                    }
                }
                Decision::Claim(id, revision, approve) => {
                    let to = if approve { ApprovalStatus::Resolving } else { ApprovalStatus::Rejected };
                    if let Some(request) = store.claim(&id.to_string(), revision, to) {
                        prop_assert!(claimed.insert(revision) && request.expires_at > now);
                    }
                    notices = store.notify_expired();
                }
                Decision::Finalize(id, revision, approve) => {
                    let to = if approve { ApprovalStatus::Approved } else { ApprovalStatus::Refused };
                    let done = store.finalize(&id.to_string(), revision, to).unwrap();
                    prop_assert!(!done || claimed.contains(&revision));
                }
                Decision::Sweep => notices = store.cleanup_expired(),
                Decision::Pass(seconds) => {
                    now += seconds;
                    clock.set_wall(now);
                }
            }
            for notice in notices {
                prop_assert!(expired.insert(notice.revision) && !claimed.contains(&notice.revision));
            }
            for id in 0..4_u8 {
                if let Some(request) = store.get(&id.to_string()) {
                    let was = known.insert(request.revision, request.status).unwrap();
                    prop_assert!(may_become(was, request.status), "{was:?} -> {:?}", request.status);
                }
            }
        }
    }

    /// Whatever is typed, a viewer reaches no worker and a gate that denies
    /// everything lets nothing through.
    #[test]
    fn roles_and_gates_stop_input(inputs in prop::collection::vec("[ -~\r\n]{0,12}", 1..12)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let gate = WordGate::new(&[("", PolicyAction::Deny)]);
            let kit = kit_with(|c| c.policy_gate = Some(gate));
            let (_, wire) = kit.worker("w").await;
            kit.hub.set_input_mode("w", InputMode::Open).await.unwrap();
            let (viewer, _) = kit.browser("w", Role::Viewer).await;
            let (admin, _) = kit.browser("w", Role::Admin).await;
            for input in &inputs {
                let got = kit.hub.submit_browser_input("w", &viewer, input).await.unwrap();
                assert!(matches!(got, InputOutcome::InvalidOwner | InputOutcome::Ignored));
                let msg = object(json!({"type": "input", "data": input}));
                let direct = kit.hub.send_browser_owned_input("w", &viewer, None, &msg).await;
                assert_eq!(direct, Err(OwnedInputDenied::NotOwner));
                kit.hub.submit_browser_input("w", &admin, input).await.unwrap();
            }
            assert!(wire.raw().is_empty());
        });
    }
}
