// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Capture sessions that have ended: listed, read, and given another owner.
//! Go: `routes_previous_sessions_test.go`, `routes_previous_sessions_patch_test.go`,
//! `routes_previous_sessions_update_auth_test.go`.

// Reason: ended sessions are kept in files only their owner may read.
#![cfg(test)]
#![cfg(unix)]

mod server_sessions_support;
mod server_support;

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use provide_uterm::capturestate::{CaptureRecord, CaptureStateStore};
use provide_uterm::hub::{new_real_clock, TermHubConfig};
use provide_uterm::server::{MemoryRegistry, ServerCore};
use provide_uterm::serverauth::{
    AuthorizationProvider, AuthorizationService, Capability, LocalAuthorizationProvider, Principal,
    Role,
};
use provide_uterm::serverconfig::{
    ConfigValue, ConnectionProfile, ConnectorTypes, SessionDefinition,
};
use serde_json::{json, Value};
use server_sessions_support::{builder_with, refused, SecretGate};
use server_support::{config, token, Reply, TestServer};
use tempfile::TempDir;
use tower::ServiceExt as _;

const ALICE_PRIVATE: &str = "pam-alice-capture-1-10";
const ALICE_OPERATOR: &str = "pam-alice-capture-2-10";
const BOB_PRIVATE: &str = "pam-bob-capture-3-10";
const BOB_PUBLIC: &str = "pam-bob-capture-4-10";
const NOT_ADMIN: &str = "admin privileges required";
const INVALID: &str = "invalid request body";

/// A session that ended `ago` seconds ago, with two rows of scrollback.
fn ended(id: &str, owner: &str, visibility: &str, screen: &str, ago: f64) -> CaptureRecord {
    let definition = json!({
        "session_id": id, "display_name": format!("{owner} (pts/1) [live]"),
        "connector_type": "pty_capture", "connector_config": {"socket_path": "/run/c/s.sock"},
        "owner": owner, "visibility": visibility,
    });
    let known = ConnectorTypes::default();
    let definition = SessionDefinition::from_value(&ConfigValue::from(&definition), &known);
    CaptureRecord {
        definition: definition.unwrap(),
        recording_instance: "i".to_owned(),
        screen: Some(screen.to_owned()),
        cols: 90,
        rows: 30,
        scrollback: vec!["one".to_owned(), "two".to_owned()],
        saved_at: new_real_clock().wall() - ago,
        ended_at: None,
        ignored_keys: Vec::new(),
    }
}

/// A server with four ended sessions and the directory they are kept in.
struct Kept {
    server: TestServer,
    root: TempDir,
}

type Provider = Arc<dyn AuthorizationProvider>;

impl Kept {
    async fn start() -> Self {
        Self::with(7, &[], None, |_| {}).await
    }

    async fn with(
        keep_days: u32,
        more: &[CaptureRecord],
        provider: Option<Provider>,
        hub: impl FnOnce(&mut TermHubConfig),
    ) -> Self {
        let root = TempDir::new().unwrap();
        let store = |persist, days| {
            let directory = root.path().join("state");
            Arc::new(CaptureStateStore::new(
                directory,
                persist,
                days,
                100,
                new_real_clock(),
            ))
        };
        let mut kept = store(false, 7);
        for record in [
            ended(
                ALICE_PRIVATE,
                "alice",
                "private",
                "alice's private secret",
                30.0,
            ),
            ended(
                ALICE_OPERATOR,
                "alice",
                "operator",
                "alice's operator screen",
                20.0,
            ),
            ended(BOB_PRIVATE, "bob", "private", "bob's screen", 10.0),
            ended(BOB_PUBLIC, "bob", "public", "bob's public screen", 5.0),
        ]
        .iter()
        .chain(more)
        {
            kept.end_record(record);
        }
        if keep_days == 0 {
            kept = store(true, 0);
        }
        let registry = Arc::new(MemoryRegistry::new());
        let authz = |core: &mut ServerCore| {
            if let Some(provider) = provider {
                core.authz = Arc::new(AuthorizationService::new(provider));
            }
        };
        let builder = builder_with(config(), &registry, hub, authz);
        let server = TestServer::run(builder.capture_state(kept).build(), registry).await;
        Self { server, root }
    }

    fn file(&self, id: &str) -> PathBuf {
        let name = format!("state/previous/{id}.json");
        self.root.path().join(name)
    }

    fn on_disk(&self, id: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.file(id)).unwrap()).unwrap()
    }

    async fn read(&self, id: &str, token: &str) -> Reply {
        let path = format!("/api/previous-sessions/{id}");
        self.server.get(&path, token).await
    }

    async fn entries(&self, token: &str) -> Vec<Value> {
        let reply = self.server.get("/api/previous-sessions", token).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()["sessions"].as_array().unwrap().clone()
    }

    async fn listed(&self, token: &str) -> Vec<String> {
        let entries = self.entries(token).await;
        let id = |entry: &Value| entry["id"].as_str().unwrap().to_owned();
        entries.iter().map(id).collect()
    }

    async fn patch(&self, id: &str, token: &str, body: Value) -> Reply {
        self.patch_raw(id, token, &body.to_string()).await
    }

    async fn patch_raw(&self, id: &str, token: &str, body: &str) -> Reply {
        let path = format!("/api/previous-sessions/{id}");
        let bearer = format!("Bearer {token}");
        let headers = [
            ("Content-Type", "application/json"),
            ("Authorization", bearer.as_str()),
        ];
        let headers = &headers[..if token.is_empty() { 1 } else { 2 }];
        self.server.raw("PATCH", &path, headers, body).await
    }
}

fn who(subject: &str, role: &str) -> String {
    token(subject, role, json!({}))
}

fn admin_of(session_id: &str) -> String {
    token(
        "scoped",
        "admin",
        json!({"admin_session_scope": session_id}),
    )
}

fn root() -> String {
    who("root", "admin")
}

fn unknown(id: &str) -> String {
    format!("unknown previous session: {id}")
}

#[tokio::test]
async fn they_are_listed_to_whoever_could_read_them() {
    let kept = Kept::start().await;
    for (token, expected) in [
        (who("alice", "viewer"), vec![ALICE_OPERATOR, ALICE_PRIVATE]),
        (who("carol", "operator"), vec![BOB_PUBLIC, ALICE_OPERATOR]),
        // History is read by fewer than the live session: not even a public one.
        (who("dave", "viewer"), vec![]),
        (
            root(),
            vec![BOB_PUBLIC, BOB_PRIVATE, ALICE_OPERATOR, ALICE_PRIVATE],
        ),
        (admin_of(ALICE_PRIVATE), vec![ALICE_PRIVATE]),
    ] {
        assert_eq!(kept.listed(&token).await, expected);
        // Reading one is allowed exactly when it is listed.
        for id in [ALICE_PRIVATE, ALICE_OPERATOR, BOB_PRIVATE, BOB_PUBLIC] {
            let reply = kept.read(id, &token).await;
            if expected.contains(&id) {
                assert_eq!(reply.status, 200, "{id}");
            } else {
                refused(&reply, 403, "insufficient privileges");
            }
        }
    }
    kept.server.stop().await;
}

#[tokio::test]
async fn a_listing_has_the_summary_and_a_read_the_screen() {
    let kept = Kept::start().await;
    let mut entry = kept.entries(&who("bob", "viewer")).await.remove(1);
    let ended_at = entry["ended_at"].take();
    assert!(ended_at.as_f64().unwrap() > 0.0);
    let expected = json!({"id": BOB_PRIVATE, "display_name": "bob (pts/1) [live]",
        "owner": "bob", "tenant_id": null, "cols": 90, "rows": 30, "ended_at": null});
    assert_eq!(entry, expected);

    let read = kept
        .read(ALICE_PRIVATE, &who("alice", "viewer"))
        .await
        .json();
    assert_eq!(read["screen"], "alice's private secret");
    assert_eq!(read["scrollback"], json!(["one", "two"]));
    assert_eq!(read.as_object().unwrap().len(), 9);
    kept.server.stop().await;
}

/// A link was given for the live stream. Whatever its token says, it lists
/// and reads none and changes nothing.
#[tokio::test]
async fn a_share_viewer_has_no_history() {
    let kept = Kept::start().await;
    let before = kept.on_disk(ALICE_PRIVATE);
    let grant = |id: &str, who: &str| format!("share:{id}:{who}");
    for token in [
        who(&grant(ALICE_PRIVATE, "blackbetty:7"), "viewer"),
        who(&grant(ALICE_PRIVATE, "viewer"), "admin"),
        who(&grant(BOB_PUBLIC, "operator"), "operator"),
        token(
            &grant(ALICE_PRIVATE, "operator"),
            "admin",
            json!({"admin_session_scope": ALICE_PRIVATE}),
        ),
    ] {
        assert_eq!(kept.listed(&token).await, Vec::<String>::new());
        for id in [ALICE_PRIVATE, BOB_PUBLIC] {
            assert_eq!(kept.read(id, &token).await.status, 403);
        }
        let reply = kept
            .patch(ALICE_PRIVATE, &token, json!({"owner": "x"}))
            .await;
        refused(&reply, 403, NOT_ADMIN);
    }
    assert_eq!(kept.on_disk(ALICE_PRIVATE), before);
    kept.server.stop().await;
}

/// Decides roles itself, as a webhook does: `policy-admin` is an admin without
/// the role in its token, and `root` a viewer with it. Counts what it is asked.
#[derive(Default)]
struct Policy {
    local: bool,
    refuses_changes: bool,
    asked: Mutex<Vec<String>>,
}

impl Policy {
    fn asks(&self, what: impl Into<String>) {
        self.asked.lock().unwrap().push(what.into());
    }

    fn count(&self, what: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|one| one.starts_with(what)).count()
    }
}

const LOCAL: LocalAuthorizationProvider = LocalAuthorizationProvider;

#[async_trait]
impl AuthorizationProvider for Policy {
    async fn capabilities_for(&self, principal: &Principal) -> BTreeSet<Capability> {
        LOCAL.capabilities_for(principal).await
    }

    async fn has_capability(&self, principal: &Principal, capability: Capability) -> bool {
        self.asks("standing");
        let admin = !self.local && principal.subject_id == "policy-admin";
        admin || LOCAL.has_capability(principal, capability).await
    }

    async fn is_admin(&self, principal: &Principal) -> bool {
        self.asks("standing");
        if self.local {
            LOCAL.is_admin(principal).await
        } else {
            principal.subject_id == "policy-admin"
        }
    }

    async fn is_owner(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        LOCAL.is_owner(principal, session).await
    }

    async fn can_read_session(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        self.asks("read");
        if self.local {
            LOCAL.can_read_session(principal, session).await
        } else {
            matches!(principal.subject_id.as_str(), "policy-admin" | "root")
        }
    }

    async fn can_read_recording(&self, _: &Principal, _: &SessionDefinition) -> bool {
        false
    }

    async fn can_create_session(&self, _: &Principal) -> bool {
        false
    }

    async fn can_mutate_session(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
        action: Capability,
    ) -> bool {
        let (subject, id) = (&principal.subject_id, &session.session_id);
        self.asks(format!("mutate {subject} {id} {}", action.as_str()));
        !self.refuses_changes && (self.local || subject == "policy-admin")
    }

    async fn can_read_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        false
    }

    async fn can_mutate_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        false
    }

    async fn resolve_browser_role(&self, _: &Principal, _: &SessionDefinition) -> Role {
        Role::Viewer
    }
}

#[tokio::test]
async fn an_admin_is_who_the_provider_says() {
    let policy = Arc::new(Policy::default());
    let provider: Provider = Arc::<Policy>::clone(&policy);
    let kept = Kept::with(7, &[], Some(provider), |_| {}).await;
    let named = who("policy-admin", "viewer");
    assert_eq!(kept.listed(&named).await.len(), 4);
    assert_eq!(kept.read(ALICE_PRIVATE, &named).await.status, 200);
    // The role in the token is not the provider's.
    assert_eq!(kept.listed(&root()).await.len(), 0);
    assert_eq!(kept.read(ALICE_PRIVATE, &root()).await.status, 403);
    let owner = json!({"owner": "x"});
    let reply = kept.patch(ALICE_PRIVATE, &root(), owner.clone()).await;
    refused(&reply, 403, NOT_ADMIN);
    assert_eq!(kept.patch(ALICE_PRIVATE, &named, owner).await.status, 200);
    // The live change's own question, about the definition it ended with.
    let question = format!("mutate policy-admin {ALICE_PRIVATE} session.control.update");
    assert_eq!((policy.count("mutate"), policy.count(&question)), (1, 1));
    kept.server.stop().await;

    let refuses = Policy {
        local: true,
        refuses_changes: true,
        ..Policy::default()
    };
    let kept = Kept::with(7, &[], Some(Arc::new(refuses)), |_| {}).await;
    let before = kept.on_disk(BOB_PRIVATE);
    let reply = kept
        .patch(BOB_PRIVATE, &root(), json!({"owner": "eve"}))
        .await;
    refused(&reply, 403, NOT_ADMIN);
    assert_eq!(kept.on_disk(BOB_PRIVATE), before);
    kept.server.stop().await;
}

/// Under a webhook provider each question is a round trip.
#[tokio::test]
async fn a_listing_asks_for_the_callers_standing_once() {
    let policy = Arc::new(Policy {
        local: true,
        ..Policy::default()
    });
    let provider: Provider = Arc::<Policy>::clone(&policy);
    let kept = Kept::with(7, &[], Some(provider), |_| {}).await;
    for token in [root(), who("carol", "operator"), who("dave", "viewer")] {
        policy.asked.lock().unwrap().clear();
        kept.listed(&token).await;
        assert!(policy.count("standing") <= 2);
        assert_eq!(policy.count("read"), 4);
    }
    kept.server.stop().await;
}

#[tokio::test]
async fn the_screen_is_redacted_as_the_live_one_is() {
    let gate = |fail| {
        move |hub: &mut TermHubConfig| {
            hub.output_policy_gate = Some(Arc::new(SecretGate { fail }));
        }
    };
    let kept = Kept::with(7, &[], None, gate(false)).await;
    let read = kept
        .read(ALICE_PRIVATE, &who("alice", "viewer"))
        .await
        .json();
    assert_eq!(read["screen"], "alice's private [REDACTED]");
    let read = kept.read(ALICE_PRIVATE, &root()).await.json();
    assert_eq!(read["screen"], "alice's private secret");
    kept.server.stop().await;

    // The screen is withheld when nobody can say what to hide in it.
    let kept = Kept::with(7, &[], None, gate(true)).await;
    let reply = kept.read(ALICE_PRIVATE, &who("alice", "viewer")).await;
    refused(&reply, 503, "output policy unavailable");
    kept.server.stop().await;
}

#[tokio::test]
async fn one_that_is_unknown_vanished_or_not_kept_is_a_404() {
    let kept = Kept::start().await;
    let ghost = "pam-alice-capture-9-9";
    let body = json!({"owner": "x"});
    refused(&kept.read(ghost, &root()).await, 404, &unknown(ghost));
    refused(
        &kept.patch(ghost, &root(), body.clone()).await,
        404,
        &unknown(ghost),
    );
    // Unknown before the caller is judged.
    let dave = who("dave", "viewer");
    assert_eq!(kept.patch(ghost, &dave, body.clone()).await.status, 404);
    std::fs::remove_file(kept.file(ALICE_PRIVATE)).unwrap();
    let reply = kept.read(ALICE_PRIVATE, &who("alice", "viewer")).await;
    refused(&reply, 404, &unknown(ALICE_PRIVATE));
    for (id, garbled) in [(ALICE_PRIVATE, false), (BOB_PRIVATE, true)] {
        if garbled {
            std::fs::write(kept.file(id), "{not json").unwrap();
        }
        refused(
            &kept.patch(id, &root(), body.clone()).await,
            404,
            &unknown(id),
        );
        assert!(!kept.listed(&root()).await.contains(&id.to_owned()));
        // Nothing is written in its place.
        assert_eq!(kept.file(id).exists(), garbled);
    }
    kept.server.stop().await;

    let off = Kept::with(0, &[], None, |_| {}).await;
    let none = TestServer::start(config()).await;
    for server in [&off.server, &none] {
        let reply = server.get("/api/previous-sessions", &root()).await;
        assert_eq!(reply.json(), json!({"sessions": []}));
        let path = format!("/api/previous-sessions/{ALICE_PRIVATE}");
        for method in ["GET", "PATCH"] {
            let reply = server.send(method, &path, &root(), Some(&body)).await;
            refused(&reply, 404, &unknown(ALICE_PRIVATE));
        }
    }
    off.server.stop().await;
    none.stop().await;
}

#[tokio::test]
async fn an_admin_sets_the_owner_and_visibility() {
    let kept = Kept::start().await;
    let before = kept.on_disk(BOB_PUBLIC);
    let mut expected = kept.entries(&root()).await.remove(0);
    expected["owner"] = json!("blackbetty:7");
    let body = json!({"owner": "blackbetty:7", "visibility": "private"});
    let reply = kept.patch(BOB_PUBLIC, &root(), body).await;
    // The listing's entry, so no screen.
    assert_eq!((reply.status, reply.json()), (200, expected));
    let mut file = kept.on_disk(BOB_PUBLIC);
    assert_eq!(file["session"]["owner"], "blackbetty:7");
    assert_eq!(file["session"]["visibility"], "private");
    // Everything else is as it was.
    file["session"]["owner"] = json!("bob");
    file["session"]["visibility"] = json!("public");
    assert_eq!(file, before);

    let new_owner = who("blackbetty:7", "viewer");
    assert_eq!(kept.listed(&new_owner).await, [BOB_PUBLIC]);
    let read = kept.read(BOB_PUBLIC, &new_owner).await.json();
    assert_eq!(read["screen"], "bob's public screen");
    assert_eq!(kept.listed(&who("bob", "viewer")).await, [BOB_PRIVATE]);
    assert_eq!(
        kept.listed(&who("carol", "operator")).await,
        [ALICE_OPERATOR]
    );

    // One field leaves the other as it was, and a restart keeps both.
    let body = json!({"visibility": "public"});
    assert_eq!(kept.patch(ALICE_OPERATOR, &root(), body).await.status, 200);
    let body = json!({"owner": "carol"});
    assert_eq!(
        kept.patch(ALICE_OPERATOR, &root(), body).await.json()["owner"],
        "carol"
    );
    let state = kept.root.path().join("state");
    let store = CaptureStateStore::new(state, false, 7, 100, new_real_clock());
    store.load_previous();
    let record = store.previous_session(ALICE_OPERATOR).unwrap();
    assert_eq!(record.definition.owner.as_deref(), Some("carol"));
    assert_eq!(record.definition.visibility.as_str(), "public");
    assert_eq!(record.screen.as_deref(), Some("alice's operator screen"));
    kept.server.stop().await;
}

/// A token that may not read bob's history may not make itself its owner and
/// read it then.
#[tokio::test]
async fn only_an_admin_who_could_take_the_session_over_changes_it() {
    let kept = Kept::start().await;
    let before = kept.on_disk(BOB_PRIVATE);
    let scoped = |scopes: &str| token("eve", "admin", json!({"scope": scopes}));
    for token in [
        who("bob", "viewer"),
        who("bob", "operator"),
        who("carol", "operator"),
        who("dave", "viewer"),
        admin_of(BOB_PRIVATE),
        admin_of(ALICE_PRIVATE),
        scoped("session.read"),
        // Taking over without the live change's capability, and the reverse.
        scoped("session.control.hijack"),
        scoped("session.control.update"),
        scoped("graphical.target.read"),
    ] {
        for body in [json!({"owner": "eve"}), json!({"visibility": "public"})] {
            let reply = kept.patch(BOB_PRIVATE, &token, body).await;
            refused(&reply, 403, NOT_ADMIN);
        }
    }
    assert_eq!(kept.on_disk(BOB_PRIVATE), before);
    for token in [
        scoped("session.control.hijack session.control.update"),
        scoped("*"),
        who("gateway", "admin"),
    ] {
        let reply = kept.patch(BOB_PRIVATE, &token, json!({"owner": "y"})).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    kept.server.stop().await;
}

/// Bodies no object can be read from.
const UNREADABLE: [&str; 9] = [
    "",
    "{not json",
    "[1]",
    "\"owner\"",
    "null",
    "7",
    "{\"owner\":\"x\"} junk",
    "{\"owner\":\"x\"}{\"owner\":\"y\"}",
    "{\"owner\":",
];

#[tokio::test]
async fn a_body_that_is_not_an_owner_or_visibility_is_a_422() {
    let kept = Kept::start().await;
    let before = kept.on_disk(ALICE_PRIVATE);
    let nothing_else = "a previous session takes owner and/or visibility, nothing else";
    let visibility = |value: &str| format!("invalid visibility for {ALICE_PRIVATE}: {value}");
    for (body, detail) in [
        ("{}", nothing_else.to_owned()),
        (
            r#"{"owner":"x","display_name":"y"}"#,
            nothing_else.to_owned(),
        ),
        (r#"{"ended_at":1.0}"#, nothing_else.to_owned()),
        (r#"{"owner":null}"#, "owner must be a string".to_owned()),
        (r#"{"owner":7}"#, "owner must be a string".to_owned()),
        (
            r#"{"owner":"x","visibility":"secret"}"#,
            visibility("'secret'"),
        ),
        (r#"{"visibility":null}"#, visibility("None")),
        (r#"{"visibility":7}"#, visibility("7")),
        (r#"{"visibility":true}"#, visibility("True")),
        (r#"{"visibility":"it's"}"#, visibility(r#""it's""#)),
    ] {
        let reply = kept.patch_raw(ALICE_PRIVATE, &root(), body).await;
        refused(&reply, 422, &detail);
    }
    for body in UNREADABLE {
        let reply = kept.patch_raw(ALICE_PRIVATE, &root(), body).await;
        refused(&reply, 422, INVALID);
    }
    for body in [&b"\xff\xfe"[..], b"{\"owner\":\"\xff\"}"] {
        let request = Request::patch(format!("/api/previous-sessions/{ALICE_PRIVATE}"))
            .header("authorization", format!("Bearer {}", root()))
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let answer = kept.server.server.handler().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 400);
    }
    assert_eq!(kept.on_disk(ALICE_PRIVATE), before);
    kept.server.stop().await;
}

/// 401, then 404, then 403, then 422, whatever the body.
#[tokio::test]
async fn a_body_is_judged_after_the_caller_and_the_session() {
    let kept = Kept::start().await;
    for body in UNREADABLE.into_iter().chain([r#"{"colour":"red"}"#]) {
        for (id, token, status) in [
            (ALICE_PRIVATE, String::new(), 401),
            ("pam-alice-capture-9-9", root(), 404),
            (ALICE_PRIVATE, who("alice", "viewer"), 403),
            (ALICE_PRIVATE, root(), 422),
            ("a.b", root(), 422),
        ] {
            let reply = kept.patch_raw(id, &token, body).await;
            assert_eq!(reply.status, status, "{id} {body:?}");
        }
    }
    kept.server.stop().await;
}

#[tokio::test]
async fn a_write_that_fails_is_a_500_and_changes_nothing() {
    let kept = Kept::start().await;
    let before = kept.on_disk(ALICE_PRIVATE);
    let directory = kept.root.path().join("state/previous");
    let mode = |mode| {
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o500);
    if std::fs::write(directory.join("probe"), "").is_ok() {
        // The superuser is not held up by permissions.
        kept.server.stop().await;
        return;
    }
    let reply = kept
        .patch(ALICE_PRIVATE, &root(), json!({"owner": "x"}))
        .await;
    mode(0o700);
    refused(&reply, 500, "previous session not saved");
    assert_eq!(kept.on_disk(ALICE_PRIVATE), before);
    let alice = who("alice", "viewer");
    assert_eq!(kept.listed(&alice).await, [ALICE_OPERATOR, ALICE_PRIVATE]);
    kept.server.stop().await;
}

/// Twenty of one owner's, the first the newest.
fn crowd(from: f64) -> Vec<CaptureRecord> {
    let one = |i: u32| {
        let id = format!("pam-carl-capture-{i}-10");
        ended(&id, "carl", "private", "s", from + f64::from(i))
    };
    (0..20).map(one).collect()
}

#[tokio::test]
async fn the_new_owners_cap_drops_the_oldest() {
    let carl = who("carl", "viewer");
    // The given one ended 30 s ago, these before that.
    let kept = Kept::with(7, &crowd(100.0), None, |_| {}).await;
    let body = json!({"owner": "carl"});
    assert_eq!(
        kept.patch(ALICE_PRIVATE, &root(), body.clone())
            .await
            .status,
        200
    );
    let listed = kept.listed(&carl).await;
    assert_eq!((listed.len(), listed[0].as_str()), (20, ALICE_PRIVATE));
    assert!(!kept.file("pam-carl-capture-19-10").exists());
    kept.server.stop().await;

    // And these after it, so that it is the one to go.
    let kept = Kept::with(7, &crowd(1.0), None, |_| {}).await;
    let reply = kept.patch(ALICE_PRIVATE, &root(), body).await;
    refused(&reply, 404, &unknown(ALICE_PRIVATE));
    assert_eq!(kept.listed(&carl).await.len(), 20);
    assert!(!kept.file(ALICE_PRIVATE).exists());
    kept.server.stop().await;
}
