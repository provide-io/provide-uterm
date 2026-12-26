// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What people make belongs to their tenant, and only its people share it:
//! sessions, profiles, logins, previous sessions, approvals, groups and leases
//! (the reference's corpus `tenantaccess`; `server_tenants.rs` has the rest).

// Reason: ended sessions are kept in files only their owner may read.
#![cfg(test)]
#![cfg(unix)]

mod server_support;
mod server_tenants_kit;

use std::sync::Arc;

use provide_uterm::capturestate::{CaptureRecord, CaptureStateStore};
use provide_uterm::hub::{new_real_clock, ApprovalRequest, ApprovalStatus, WorkerConn};
use provide_uterm::hub::{SocketError, WorkerSocket};
use provide_uterm::tunnel::{hash_token, TokenRecord};
use serde_json::{json, Value};
use server_tenants_kit::{
    about, asking, bearer, corpus, empty, ids, object, place, place_with, rows, said, session,
    Place, NOWHERE, STRANGER,
};

const PROFILES: &str = "/api/profiles";

fn profile() -> Value {
    json!({"name": "p", "connector_type": "ssh", "host": "192.0.2.1"})
}

fn login(event: &str) -> Value {
    json!({"event": event, "username": "alice", "tty": "pts/7"})
}

/// Makes something, which has to work.
async fn make(place: &Place, corpus: &Value, name: &str, path: &str, body: &Value) -> Value {
    let answer = place.ask(corpus, name, "POST", path, body).await;
    assert_eq!(answer.0, 200, "{name} {path} {}", answer.1);
    serde_json::from_str(&answer.1).unwrap()
}

#[tokio::test]
async fn what_somebody_makes_is_of_their_tenant() {
    let corpus = corpus();
    let cases = rows(&corpus["makes"]);
    assert_eq!(cases.len(), 8);
    for case in cases {
        let method = case["method"].as_str().unwrap();
        let of_anybody = object(
            &case["tenant_id"]
                .as_object()
                .map_or_else(|| json!({"alice of acme": null}), |made| json!(made)),
        )
        .clone();
        for (name, want) in of_anybody {
            let is_change = case["tenant_id"].is_null();
            let place = if is_change {
                place(&corpus).await
            } else {
                empty(&corpus).await
            };
            let mut path = case["path"].as_str().unwrap().to_owned();
            if path.contains("{profile_id}") {
                let made = make(&place, &corpus, &name, PROFILES, &profile()).await;
                path = path.replace("{profile_id}", made["profile_id"].as_str().unwrap());
            }
            let mut body = case["body"].clone();
            body["tenant_id"] = if is_change { "globex" } else { "acme" }.into();
            let refused = place.ask(&corpus, &name, method, &path, &body).await;
            let text: Value = serde_json::from_str(&refused.1).unwrap();
            let shown = json!({"status": refused.0, "body": text});
            assert_eq!(shown, case["refused"], "{name} {method} {path}");
            if is_change {
                continue;
            }
            let mut made = make(&place, &corpus, &name, &path, &case["body"]).await;
            let id = made.get("session_id").or_else(|| made.get("tunnel_id"));
            if let Some(id) = id.and_then(Value::as_str) {
                let path = format!("/api/sessions/{id}");
                made = place.read(&corpus, &name, &path).await;
            }
            assert_eq!(made["tenant_id"], want, "{name} {path}");
        }
    }
}

#[tokio::test]
async fn a_shared_profile_is_shared_within_the_tenant() {
    let corpus = corpus();
    let cases = rows(&corpus["profiles"]);
    assert_eq!(cases.len(), 2);
    for case in cases {
        for name in asking(&corpus) {
            let place = empty(&corpus).await;
            let mut wanted = profile();
            wanted["visibility"] = case["visibility"].clone();
            let made = make(&place, &corpus, "alice of acme", PROFILES, &wanted).await;
            let id = made["profile_id"].as_str().unwrap();
            let listed = place.read(&corpus, &name, PROFILES).await;
            let is_listed = rows(&listed).contains(&made);
            assert_eq!(case["listed"][&name], is_listed, "{name}");
            for (method, path, body) in [
                ("GET", "/api/profiles/{profile_id}", Value::Null),
                (
                    "PUT",
                    "/api/profiles/{profile_id}",
                    json!({"name": "renamed"}),
                ),
                ("POST", "/api/profiles/{profile_id}/connect", json!({})),
                ("DELETE", "/api/profiles/{profile_id}", Value::Null),
            ] {
                let mut answers = Vec::new();
                for id in [id, "profile-0"] {
                    let path = path.replace("{profile_id}", id);
                    let answer = place.ask(&corpus, &name, method, &path, &body).await;
                    answers.push(about(answer, id));
                }
                let want = &case["answers"][format!("{method} {path}")][&name];
                assert_eq!(said(&answers[0], &answers[1]), *want, "{method} {name}");
            }
        }
    }
}

#[tokio::test]
async fn a_relayed_login_is_of_the_tenant_that_reports_it() {
    let corpus = corpus();
    let cases = rows(&corpus["logins"]);
    assert_eq!(cases.len(), 16);
    for case in cases {
        let place = empty(&corpus).await;
        let path = "/api/pam-events";
        let opened = make(&place, &corpus, "alice of acme", path, &login("open")).await;
        let (by, event) = (
            case["by"].as_str().unwrap(),
            case["event"].as_str().unwrap(),
        );
        let answer = place.ask(&corpus, by, "POST", path, &login(event)).await;
        assert_eq!(answer.0, case["status"], "{case} {}", answer.1);
        let path = format!("/api/sessions/{}", opened["session_id"].as_str().unwrap());
        let there = place.ask(&corpus, "root", "GET", &path, &Value::Null).await;
        assert_eq!(there.0 == 200, case["there"] == true, "{case}");
    }
}

#[tokio::test]
async fn a_previous_session_is_there_for_its_tenant_only() {
    let corpus = corpus();
    let golden = &corpus["previous"];
    let ended = rows(&golden["ended"]);
    let people = object(&golden["people"]);
    assert_eq!((ended.len(), people.len()), (3, 8));
    let nothing = json!({"sessions": [], "people": corpus["people"]});
    for (name, want) in people {
        let seed = |builder: provide_uterm::server::ServerBuilder, home: &tempfile::TempDir| {
            let clock = new_real_clock();
            let now = clock.wall();
            let at = home.path().join("ended");
            let kept = CaptureStateStore::new(at, false, 7, 100, clock);
            for (described, ago) in ended.iter().zip([0.0, 1.0, 2.0]) {
                let settings = json!({
                    "display_name": "alice", "connector_type": "pty_capture",
                    "connector_config": {"socket_path": "/run/uterm-capture/s.sock"},
                });
                let mut record = CaptureRecord::new(session(described, &settings), "i");
                record.screen = Some("bye".to_owned());
                (record.cols, record.rows) = (90, 30);
                record.saved_at = now - ago;
                kept.end_record(&record);
            }
            builder.capture_state(Arc::new(kept))
        };
        let place = place_with(&nothing, |_| {}, seed).await;
        let path = "/api/previous-sessions";
        let kept = place.read(&corpus, name, path).await;
        let mut listed = Vec::new();
        for one in rows(&kept["sessions"]) {
            assert_eq!(one["tenant_id"], "acme");
            listed.push(one["id"].as_str().unwrap());
        }
        listed.sort_unstable();
        assert_eq!(json!(listed), want["listed"], "{name}");
        for (method, body) in [
            ("GET", Value::Null),
            ("PATCH", json!({"visibility": "public"})),
        ] {
            let path = format!("{path}/{NOWHERE}");
            let unknown = place.ask(&corpus, name, method, &path, &body).await;
            let unknown = about(unknown, NOWHERE);
            for one in ended.iter().rev() {
                let id = one["session_id"].as_str().unwrap();
                let path = path.replace(NOWHERE, id);
                let answer = place.ask(&corpus, name, method, &path, &body).await;
                let said = said(&about(answer, id), &unknown);
                assert_eq!(said, want["answers"][method][id], "{name} {method} {id}");
            }
        }
    }
}

/// A held command is for the admins of all the sessions it is for.
#[tokio::test]
async fn a_held_command_waits_for_the_admins_of_its_sessions() {
    let corpus = corpus();
    let golden = &corpus["approvals"];
    let (waiting, people) = (object(&golden["waiting"]), object(&golden["people"]));
    assert_eq!((waiting.len(), people.len()), (6, 8));
    for (name, want) in people {
        let place = place(&corpus).await;
        let state = place.server.server.state();
        for (id, sessions) in waiting {
            let sessions: Vec<String> = serde_json::from_value(sessions.clone()).unwrap();
            let is_fanout = sessions.len() > 1;
            let now = state.clock.wall();
            let request = ApprovalRequest {
                id: id.clone(),
                worker_id: if is_fanout {
                    String::new()
                } else {
                    sessions[0].clone()
                },
                submitter_id: "alice".to_owned(),
                submitter_tenant_id: None,
                command: "reboot".to_owned(),
                status: ApprovalStatus::Pending,
                created_at: now,
                expires_at: now + 60.0,
                group_id: None,
                is_fanout,
                worker_ids: if is_fanout { sessions } else { Vec::new() },
                revision: 0,
                origin_browser: None,
                origin_generation: None,
            };
            state.hub.approvals().add(request).unwrap();
        }
        let path = "/api/approvals";
        let sees = place.ask(&corpus, name, "GET", path, &Value::Null).await;
        let sees = if sees.0 == 200 {
            let shown: Value = serde_json::from_str(&sees.1).unwrap();
            let mut ids: Vec<_> = rows(&shown).iter().map(|one| one["id"].clone()).collect();
            ids.sort_by_key(|id| id.as_str().map(str::to_owned));
            json!(ids)
        } else {
            "refused".into()
        };
        assert_eq!(sees, want["sees"], "{name}");
        let reject = |name: String, id: String| {
            let path = format!("{path}/{}/reject", id.replace(' ', "%20"));
            let (place, corpus) = (&place, &corpus);
            async move {
                let answer = place.ask(corpus, &name, "POST", &path, &Value::Null).await;
                about(answer, &id)
            }
        };
        let unknown = reject(STRANGER.to_owned(), "unknown".to_owned()).await;
        for id in waiting.keys() {
            let said = said(&reject(name.clone(), id.clone()).await, &unknown);
            assert_eq!(said, want["rejects"][id], "{name} {id}");
        }
    }
}

/// Whoever submitted a command does not decide about it, and somebody of the
/// same name in another tenant is not them.
#[tokio::test]
async fn an_own_command_is_told_by_name_and_tenant() {
    let corpus = corpus();
    for (tenant, status) in [(Some("acme"), 403), (Some("globex"), 200), (None, 200)] {
        let place = place(&corpus).await;
        let state = place.server.server.state();
        let now = state.clock.wall();
        let request = ApprovalRequest {
            id: "one".to_owned(),
            worker_id: "acmes-private".to_owned(),
            submitter_id: "boss".to_owned(),
            submitter_tenant_id: tenant.map(str::to_owned),
            command: "reboot".to_owned(),
            status: ApprovalStatus::Pending,
            created_at: now,
            expires_at: now + 60.0,
            group_id: None,
            is_fanout: false,
            worker_ids: Vec::new(),
            revision: 0,
            origin_browser: None,
            origin_generation: None,
        };
        state.hub.approvals().add(request).unwrap();
        let path = "/api/approvals/one/reject";
        let answer = place
            .ask(&corpus, "boss of acme", "POST", path, &Value::Null)
            .await;
        assert_eq!(answer.0, status, "{tenant:?} {}", answer.1);
    }
}

const GROUPS: &str = "/api/fanout/groups";

#[tokio::test]
async fn a_group_is_of_sessions_and_people_of_one_tenant() {
    let corpus = corpus();
    let made = rows(&corpus["groups"]["made"]);
    assert_eq!(made.len(), 21);
    for case in made {
        let place = place(&corpus).await;
        let body = json!({"name": "g", "worker_ids": case["members"]});
        let by = case["by"].as_str().unwrap();
        let answer = place.ask(&corpus, by, "POST", GROUPS, &body).await;
        let text: Value = serde_json::from_str(&answer.1).unwrap();
        assert_eq!(answer.0, case["status"], "{case} {text}");
        assert_eq!(text["error"], case["error"], "{case}");
    }
    let seen = object(&corpus["groups"]["seen"]);
    assert_eq!(seen.len(), 5);
    for (name, want) in seen {
        let place = place(&corpus).await;
        let body = json!({"name": "g", "worker_ids": [&ids(&corpus)[0]]});
        let group = make(&place, &corpus, "boss of acme", GROUPS, &body).await;
        let at = format!("{GROUPS}/{}", group["group_id"].as_str().unwrap());
        let grants = format!("{at}/grants");
        let ann = json!({"grantee": "ann"});
        let granted = place
            .ask(&corpus, "boss of acme", "POST", &grants, &ann)
            .await;
        assert_eq!(granted.0, 204);
        let listed = place.read(&corpus, name, GROUPS).await;
        let send = json!({"data": "x"});
        let sends = place
            .ask(&corpus, name, "POST", &format!("{at}/send"), &send)
            .await;
        let eve = json!({"grantee": "eve"});
        let granted = place.ask(&corpus, name, "POST", &grants, &eve).await;
        let deleted = place.ask(&corpus, name, "DELETE", &at, &Value::Null).await;
        let got = json!({
            "lists": rows(&listed).len() == 1, "sends": sends.0,
            "grants": granted.0, "deletes": deleted.0,
        });
        assert_eq!(got, *want, "{name}");
    }
}

struct Quiet;

#[async_trait::async_trait]
impl WorkerSocket for Quiet {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }
}

/// A link lets somebody of another tenant take a lease, and give back their
/// own: no more.
#[tokio::test]
async fn a_lease_is_somebodys_of_a_tenant() {
    let corpus = corpus();
    let cases = rows(&corpus["leases"]);
    assert_eq!(cases.len(), 14);
    let id = &ids(&corpus)[0];
    let link = "the-control-link";
    let cookie = format!("uterm_tunnel_{id}={link}");
    for case in cases {
        let place = place(&corpus).await;
        let state = place.server.server.state();
        let worker = WorkerConn::new(Quiet);
        state.hub.register_worker(id, &worker, false).await.unwrap();
        let record = TokenRecord {
            control_token_hash: hash_token(link),
            tunnel_type: "terminal".to_owned(),
            expires_at: f64::MAX,
            ..TokenRecord::default()
        };
        state.tunnels.put_token(id, record);
        let at = format!("/worker/{id}/hijack");
        let post = |path: String, name: &str, link: bool, body: &str| {
            let bearer = format!("Bearer {}", bearer(&corpus, name));
            let (server, cookie, body) = (&place.server, &cookie, body.to_owned());
            async move {
                let mut headers = vec![
                    ("authorization", bearer.as_str()),
                    ("content-type", "application/json"),
                ];
                if link {
                    headers.push(("cookie", cookie));
                }
                server.raw("POST", &path, &headers, &body).await
            }
        };
        let held_by = case["held_by"].as_str().unwrap();
        let with_link = held_by == "alice of globex";
        let body = r#"{"lease_s": 60}"#;
        let lease = post(format!("{at}/acquire"), held_by, with_link, body).await;
        assert_eq!(lease.status, 200, "{case} {}", lease.body);
        let lease = lease.json()["hijack_id"].as_str().unwrap().to_owned();
        let by = case["released_by"].as_str().unwrap();
        let path = format!("{at}/{lease}/release");
        let answer = post(path, by, case["link"] == true, "").await;
        assert_eq!(answer.status, case["status"], "{case} {}", answer.body);
    }
}
