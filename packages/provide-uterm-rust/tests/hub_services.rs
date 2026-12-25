// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Polling, resume tokens, prompt guards, typing heuristics and policy
//! contexts.

#![cfg(test)]
#![allow(clippy::float_cmp)] // manual clock values are exact

mod hub_kit;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hub_kit::*;
use provide_uterm::hub::*;
use serde_json::{json, Value};

fn snapshot(screen: &str, ts: f64) -> Event {
    object(
        json!({"type": "snapshot", "screen": screen, "ts": ts, "prompt_detected": {"prompt_id": "sh"}}),
    )
}

#[test]
fn rest_helpers_golden() {
    let golden = golden("rest_helpers");
    assert_eq!(golden["max_expect_regex_len"], MAX_EXPECT_REGEX_LEN);
    let snapshot = |case: &Value| case["snapshot"].as_object().cloned();
    for case in cases(&golden, "prompt_ids") {
        assert_eq!(
            extract_prompt_id(snapshot(case).as_ref()),
            case["prompt_id"].as_str(),
            "{case}"
        );
    }
    for case in cases(&golden, "matches") {
        let regex = compile_expect_regex(case["expect_regex"].as_str()).unwrap();
        let got = snapshot_matches(
            snapshot(case).as_ref(),
            case["expect_prompt_id"].as_str(),
            regex.as_ref(),
        );
        assert_eq!(got, case["matched"], "{case}");
    }
    for case in cases(&golden, "compiles") {
        match compile_expect_regex(case["pattern"].as_str()) {
            Ok(regex) => assert_eq!(
                json!([true, regex.is_none()]),
                json!([case["ok"], case["is_none"]])
            ),
            Err(error) => {
                assert_eq!(
                    (&json!(false), error.kind.as_str()),
                    (&case["ok"], case["kind"].as_str().unwrap())
                );
                let expected = case["message"].as_str().unwrap();
                if error.kind == PromptRegexErrorKind::Invalid {
                    // The engine's own words follow the prefix.
                    assert!(error.message.starts_with("invalid expect_regex: "));
                } else {
                    assert_eq!(error.to_string(), expected);
                }
            }
        }
    }
}

#[tokio::test]
async fn wait_for_snapshot() {
    let kit = kit();
    assert_eq!(kit.hub.wait_for_snapshot("nope", 100, None).await, None);
    let (conn, wire) = kit.worker("w").await;
    kit.clock.set_step(0.08);
    kit.take_log();
    kit.hub.update_last_snapshot("w", snapshot("old", WALL));
    assert_eq!(kit.hub.wait_for_snapshot("w", 200, None).await, None);
    assert_eq!(kit.clock.sleeps(), [0.08; 3]);
    assert_eq!(kit.take_log(), ["metric:snapshot_wait_timeout"]);
    assert_eq!(wire.types(), ["snapshot_req"]);
    kit.hub
        .update_last_snapshot("w", snapshot("new", WALL + 0.1));
    let got = kit.hub.wait_for_snapshot("w", 0, None).await.unwrap();
    assert_eq!(got["screen"], "new");
    // Worker clocks may lag: with sequence numbers they do not matter.
    kit.hub
        .commit_snapshot_event("w", &snapshot("late", 0.0), &conn)
        .unwrap();
    assert!(kit.hub.wait_for_snapshot("w", 0, Some(0)).await.is_some());
    assert!(kit.hub.wait_for_snapshot("w", 0, Some(1)).await.is_none());
    kit.hub
        .update_last_snapshot("w", object(json!({"screen": "no time"})));
    assert!(kit.hub.wait_for_snapshot("w", 0, Some(0)).await.is_none());
}

#[tokio::test]
async fn wait_for_guard() {
    let kit = kit();
    let hub = &kit.hub;
    let (_, wire) = kit.worker("w").await;
    let unsafe_guard = hub.wait_for_guard("w", None, Some("(a+)+"), 100, 20).await;
    assert!(unsafe_guard
        .reason
        .unwrap()
        .starts_with("unsafe expect_regex: "));
    assert!(wire.raw().is_empty());
    let none = hub.wait_for_guard("w", Some(""), None, 100, 20).await;
    assert_eq!(
        none,
        GuardOutcome {
            matched: true,
            snapshot: None,
            reason: None
        }
    );
    assert_eq!(wire.take().len(), 1);
    assert!(
        hub.wait_for_guard("nope", None, None, 100, 20)
            .await
            .matched
    );

    kit.clock.set_step(0.02);
    let start = kit.clock.monotonic();
    let missing = hub.wait_for_guard("w", Some("sh"), None, 0, 0).await;
    assert_eq!(
        missing.reason.as_deref(),
        Some("prompt_guard_not_satisfied")
    );
    assert!(!missing.matched && kit.clock.monotonic() - start >= 0.05);
    assert_eq!(kit.clock.sleeps(), [0.02; 3]);
    assert_eq!(wire.take().len(), 4, "one, and again whenever nothing came");

    hub.update_last_snapshot("w", snapshot("$ ready", 5.0));
    let sleeps = kit.clock.sleeps().len();
    let found = hub
        .wait_for_guard("w", Some("sh"), Some("READY$"), 1000, 100)
        .await;
    assert_eq!((found.matched, found.reason), (true, None));
    assert_eq!(kit.clock.sleeps().len(), sleeps);
    let wrong = hub.wait_for_guard("w", Some("zsh"), None, 60, 20).await;
    assert_eq!(wrong.snapshot.unwrap()["ts"], 5.0);
}

#[tokio::test]
async fn resume_store() {
    let clock = Arc::new(ManualClock::new(WALL));
    let store = InMemoryResumeStore::new(clock.clone());
    assert!(store.is_empty());
    let token = store.create("w", Role::Operator, 10.0).await.unwrap();
    assert_eq!(token.len(), 43);
    assert_ne!(
        token,
        store.create("w", Role::Operator, 20.0).await.unwrap()
    );
    let session = store.get(&token).await.unwrap().unwrap();
    assert_eq!(
        (session.worker_id.as_str(), session.role),
        ("w", Role::Operator)
    );
    assert_eq!(
        (
            session.created_at,
            session.expires_at,
            session.wall_created_at
        ),
        (0.0, 10.0, WALL)
    );
    assert!(!session.was_hijack_owner && !format!("{session:?}").contains(&token));
    store.mark_hijack_owner(&token, true).await.unwrap();
    store.mark_hijack_owner("nope", true).await.unwrap();
    clock.set_monotonic(10.0);
    assert!(
        store
            .consume(&token)
            .await
            .unwrap()
            .unwrap()
            .was_hijack_owner
    );
    assert!(store.consume(&token).await.unwrap().is_none());
    assert_eq!(store.len(), 1);
    clock.set_monotonic(20.1);
    assert_eq!(store.cleanup_expired(), 1);
    let short = store
        .create("w", Role::Viewer, f64::INFINITY)
        .await
        .unwrap();
    assert!(store.get(&short).await.unwrap().is_some());
    clock.set_monotonic(21.0);
    assert!(store.get(&short).await.unwrap().is_none() && store.is_empty());
    let late = store.create("w", Role::Viewer, 1.0).await.unwrap();
    clock.set_monotonic(30.0);
    assert!(store.consume(&late).await.unwrap().is_none());
    let revoked = store.create("w", Role::Viewer, 1.0).await.unwrap();
    store.revoke(&revoked).await.unwrap();
    assert!(store.is_empty() && format!("{store:?}").starts_with("InMemory"));
}

#[tokio::test]
async fn heuristics_golden() {
    let golden = golden("router_behavioral");
    for case in cases(&golden, "heuristics") {
        let kit = kit();
        let (ws, _) = kit.browser("w", Role::Viewer).await;
        for at in case["timestamps"].as_array().unwrap() {
            kit.clock.set_monotonic(at.as_f64().unwrap());
            kit.hub.record_keystroke(&ws);
        }
        let got = kit.hub.get_heuristics(&ws);
        let close = |a: f64, b: &Value| (a - b.as_f64().unwrap()).abs() <= 1e-9 * a.abs().max(1.0);
        assert!(
            close(got.cps, &case["cps"]) && close(got.jitter, &case["jitter"]),
            "{case} {got:?}"
        );
        assert_eq!(got.timestamp, WALL);
    }
    let ring = &golden["ring"];
    let kit = kit();
    let (a, _) = kit.browser("w", Role::Viewer).await;
    let (b, _) = kit.browser("w", Role::Viewer).await;
    for n in 0..60 {
        // The first ten, ten times as fast, must fall out of the ring.
        let at = if n < 10 {
            NOW + f64::from(n) / 10.0
        } else {
            NOW + f64::from(n)
        };
        kit.clock.set_monotonic(at);
        kit.hub.record_keystroke(&a);
    }
    assert_eq!(
        kit.hub.get_heuristics(&a).cps,
        ring["cps"].as_f64().unwrap()
    );
    assert_eq!(kit.hub.get_heuristics(&b).cps, 0.0);
    kit.hub
        .cleanup_browser_disconnect("w", &a, false)
        .await
        .unwrap();
    kit.hub.record_keystroke(&a);
    kit.hub.record_keystroke(&a);
    assert_eq!(
        kit.hub.get_heuristics(&a),
        ConnectionHeuristics {
            timestamp: WALL,
            ..Default::default()
        }
    );
}

/// Denies by subject and fails for `broken`.
struct Audit(Mutex<Vec<(PolicyContext, BehavioralThresholds)>>);

#[async_trait]
impl BehavioralAuditGate for Audit {
    async fn audit_connection(
        &self,
        _: ConnectionHeuristics,
        context: &PolicyContext,
        thresholds: BehavioralThresholds,
    ) -> Result<PolicyDecision, PolicyGateError> {
        self.0.lock().unwrap().push((context.clone(), thresholds));
        match context.client_id.as_str() {
            "broken" => Err(PolicyGateError("down".to_owned())),
            "bot" => Ok(PolicyDecision::new(PolicyAction::Deny)),
            "robot" => Ok(PolicyDecision {
                reason: Some("too even".to_owned()),
                ..PolicyDecision::new(PolicyAction::Deny)
            }),
            "slow" => Ok(PolicyDecision::new(PolicyAction::Hold)),
            _ => Ok(PolicyDecision::allow()),
        }
    }
}

#[tokio::test]
async fn behavioral_audit() {
    kit().hub.audit_all_browsers().await;
    let gate = Arc::new(Audit(Mutex::default()));
    let thresholds = BehavioralThresholds {
        max_cps: Some(9.0),
        min_jitter: None,
    };
    let kit = kit_with(|c| {
        c.behavioral_audit_gate = Some(gate.clone());
        c.behavioral_thresholds = thresholds;
    });
    let mut wires = Vec::new();
    for subject in ["broken", "bot", "robot", "slow", "human"] {
        let (ws, wire) = browser_as(Some(principal(subject, &["operator"])));
        kit.hub
            .register_browser("w", &ws, Role::Viewer, false)
            .await
            .unwrap();
        wires.push(wire.clone());
    }
    kit.hub.audit_all_browsers().await;
    let closes: Vec<_> = wires.iter().map(|w| w.closes()).collect();
    let closed = |reason: &str| vec![(1008_u16, reason.to_owned())];
    assert_eq!(
        closes,
        [
            vec![],
            closed("Behavioral anomaly"),
            closed("too even"),
            vec![],
            vec![]
        ]
    );
    let seen = gate.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 5);
    assert!(seen
        .iter()
        .all(|(c, t)| c.action.as_deref() == Some("behavioral_audit") && *t == thresholds));
}

#[tokio::test(start_paused = true)]
async fn the_audit_runs_regularly() {
    let gate = Arc::new(Audit(Mutex::default()));
    let kit = kit_with(|c| {
        c.behavioral_audit_gate = Some(gate.clone());
        c.clock = Some(Arc::new(RealClock::new()));
    });
    kit.browser("w", Role::Viewer).await;
    let hub = kit.hub.clone();
    kit.hub
        .spawn_background(async move { hub.run_behavioral_audit_loop().await });
    tokio::time::sleep(std::time::Duration::from_secs(61)).await;
    assert_eq!(gate.0.lock().unwrap().len(), 2);
    assert_eq!(kit.hub.shutdown().await, 1);
}

enum Answer {
    Name(Option<&'static str>),
    Reject,
    Fail,
    Hang,
}

#[async_trait]
impl RoleResolver for Answer {
    async fn resolve_role(
        &self,
        _: &BrowserConn,
        worker_id: &str,
    ) -> Result<Option<String>, RoleResolveError> {
        assert_eq!(worker_id, "w");
        match self {
            Self::Name(name) => Ok(name.map(str::to_owned)),
            Self::Reject => Err(WebSocketRejection {
                code: 4401,
                reason: "who?".to_owned(),
            }
            .into()),
            Self::Fail => Err(RoleResolveError::Failed("db".to_owned())),
            Self::Hang => std::future::pending().await,
        }
    }
}

#[tokio::test(start_paused = true)]
async fn role_resolution() {
    let resolve = |answer: Answer| async move {
        let kit = kit_with(|c| c.resolve_browser_role = Some(Arc::new(answer)));
        let got = kit.hub.resolve_role_for_browser(&browser().0, "w").await;
        (got, kit.take_log())
    };
    assert_eq!(
        kit().hub.resolve_role_for_browser(&browser().0, "w").await,
        Ok(Role::Viewer)
    );
    assert_eq!(
        resolve(Answer::Name(Some("admin"))).await.0,
        Ok(Role::Admin)
    );
    assert_eq!(
        resolve(Answer::Name(Some("root"))).await.0,
        Ok(Role::Viewer)
    );
    assert_eq!(resolve(Answer::Name(None)).await.0, Ok(Role::Viewer));
    let Err(HubError::Rejected(rejection)) = resolve(Answer::Reject).await.0 else {
        panic!()
    };
    assert_eq!(rejection.code, 4401);
    let failed = Err(HubError::BrowserRoleResolution("w".to_owned()));
    assert_eq!(resolve(Answer::Fail).await.0, failed);
    let (got, log) = resolve(Answer::Hang).await;
    assert_eq!(
        (got, log),
        (
            failed,
            vec!["metric:browser_role_resolution_timeout".to_owned()]
        )
    );
}

struct Identity(Option<PrincipalRef>);

#[async_trait]
impl IdentityProvider for Identity {
    async fn resolve_principal(
        &self,
        _: &BrowserConn,
    ) -> Result<Option<PrincipalRef>, PolicyGateError> {
        match &self.0 {
            Some(PrincipalRef::Name(name)) if name == "fail" => {
                Err(PolicyGateError("idp".to_owned()))
            }
            other => Ok(other.clone()),
        }
    }
}

#[tokio::test]
async fn policy_context() {
    let kit = kit();
    let (ws, _) = kit.browser("w", Role::Operator).await;
    let context = kit
        .hub
        .prepare_policy_context(&ws, "w", None)
        .await
        .unwrap();
    assert_eq!(
        (context.client_id.as_str(), context.role),
        ("anonymous", Some(Role::Operator))
    );
    assert!(context.metadata.is_empty() && context.action.is_none());
    assert_eq!(
        kit.hub
            .prepare_policy_context(&ws, "nope", None)
            .await
            .unwrap()
            .role,
        None
    );

    let (alice, _) = browser_as(Some(principal("alice", &["admin", "operator"])));
    let context = kit
        .hub
        .prepare_policy_context(&alice, "w", Some("input"))
        .await
        .unwrap();
    assert_eq!(
        (context.client_id.as_str(), context.role),
        ("alice", Some(Role::Admin))
    );
    assert_eq!(
        context.metadata["principal"],
        json!({"subject_id": "alice", "roles": ["admin", "operator"]})
    );
    let (named, _) = browser_as(Some(PrincipalRef::Name("bob".to_owned())));
    let context = kit
        .hub
        .prepare_policy_context(&named, "w", None)
        .await
        .unwrap();
    assert_eq!(
        (context.client_id.as_str(), &context.metadata["principal"]),
        ("bob", &json!("bob"))
    );
    assert_eq!(PrincipalRef::Name(String::new()).subject(), None);
    assert_eq!(principal("alice", &[]).subject(), Some("alice"));

    for (claims, role) in [
        (json!({"admin": 1}), Role::Admin),
        (json!({"is_admin": "yes", "operator": true}), Role::Admin),
        (
            json!({"admin": 0, "is_admin": "", "operator": [1]}),
            Role::Operator,
        ),
        (json!({"admin": null, "operator": {}}), Role::Viewer),
    ] {
        let holder = PrincipalRef::Principal(Principal {
            subject_id: "carol".to_owned(),
            roles: std::iter::once("admin".to_owned()).collect(),
            claims: object(claims),
        });
        let kit = kit_with(|c| {
            c.delegate_roles = false;
            c.identity_provider = Some(Arc::new(Identity(Some(holder))));
        });
        let context = kit
            .hub
            .prepare_policy_context(&ws, "w", None)
            .await
            .unwrap();
        assert_eq!(context.role, Some(role));
        assert!(context.metadata["principal"].get("claims").is_none());
    }
    let failing = Identity(Some(PrincipalRef::Name("fail".to_owned())));
    let kit = kit_with(|c| c.identity_provider = Some(Arc::new(failing)));
    assert!(kit
        .hub
        .prepare_policy_context(&ws, "w", None)
        .await
        .is_err());
}
