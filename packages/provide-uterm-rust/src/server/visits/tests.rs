// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The corpus `withdrawn`, asked of the judge, and how visits are watched. What
//! a whole server makes of them is in `on_server`.

mod on_server;
mod watching;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use super::super::core::BrowserRoles;
use super::super::registry::SessionRegistry as _;
use super::super::registry_memory::MemoryRegistry;
use super::super::routes_tunnels::{agent_of, sweep_once, Agent};
use super::super::state::ServerBuilder;
use super::super::{AppState, ServerCore};
use super::*;
use crate::hub::{Clock as _, ManualClock};
use crate::serverauth::{
    unanswered, ApiKeyStore, AuthRequest, AuthorizationProvider, AuthorizationService, Capability,
    LocalAuthorizationProvider,
};
use crate::serverconfig::{
    ConfigValue, ConnectionProfile, ConnectorTypes, Secret, SessionDefinition, UtermServerConfig,
};
use crate::tunnel::{hash_token, MemStore, Store as _, TokenRecord};

const NOW: f64 = 1_800_000_000.0;
const DOORS: [(&str, Door); 4] = [
    ("terminal", Door::Terminal),
    ("console", Door::Console),
    ("reader", Door::Reader),
    ("lease", Door::Lease),
];
const LINKS: [Option<&str>; 3] = [None, Some("watch"), Some("drive")];

fn corpus() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/withdrawn_golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn rows<'a>(corpus: &'a Value, section: &str, count: usize) -> &'a [Value] {
    let rows = corpus[section].as_array().unwrap();
    assert_eq!(rows.len(), count, "{section}");
    rows
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

const CAUSES: [(&str, Cause); 5] = [
    ("link", Cause::Link),
    ("changed", Cause::Changed),
    ("unanswered", Cause::Unanswered),
    ("signed out", Cause::SignedOut),
    ("tunnel", Cause::Tunnel),
];

fn named(cause: Cause) -> &'static str {
    let (name, _) = CAUSES.iter().find(|(_, one)| *one == cause).unwrap();
    name
}

fn said(end: Option<&End>) -> Value {
    end.map_or(
        Value::Null,
        |end| json!({"as": named(end.cause), "status": end.status, "detail": end.detail}),
    )
}

#[test]
fn ends_golden() {
    let corpus = corpus();
    assert_eq!(corpus["ends"].as_object().unwrap().len(), CAUSES.len());
    for (name, cause) in CAUSES {
        let (code, reason) = cause.close();
        let mut end = json!({"code": code, "reason": reason});
        if let Some(event) = cause.event() {
            end["event"] = json!({"type": event, "reason": reason});
        }
        assert_eq!(end, corpus["ends"][name], "{name}");
    }
}

#[test]
fn patience_golden() {
    let corpus = corpus();
    let every_s = corpus["every_s"].as_f64().unwrap();
    assert_eq!(RECHECK_EVERY, Duration::from_secs_f64(every_s));
    for row in rows(&corpus, "patience", 6) {
        let mut patience = Patience::default();
        for step in row["steps"].as_array().unwrap() {
            let Some(at) = step["at"].as_f64() else {
                patience.answered();
                continue;
            };
            let pause = patience.pause(at);
            assert_eq!(json!(pause), step["again_in_s"], "{} {step}", row["name"]);
        }
    }
}

/// One session, its links and an API key, as somebody finds them who comes.
struct World<'a> {
    corpus: &'a Value,
    registry: Arc<MemoryRegistry>,
    tunnels: Arc<MemStore>,
    keys: Arc<ApiKeyStore>,
    key_id: String,
    authz: Arc<AuthorizationService>,
    roles: Arc<BrowserRoles>,
    clock: Arc<ManualClock>,
    judge: SessionJudge,
}

fn session(like: &Value) -> SessionDefinition {
    let mut like = like.clone();
    like["session_id"] = "s1".into();
    SessionDefinition::from_value(&ConfigValue::from(&like), &ConnectorTypes::default()).unwrap()
}

impl<'a> World<'a> {
    fn new(corpus: &'a Value, named: &str, change: &Value) -> Self {
        Self::judged_by(corpus, named, change, Arc::new(LocalAuthorizationProvider))
    }

    fn judged_by(
        corpus: &'a Value,
        named: &str,
        change: &Value,
        provider: Arc<dyn AuthorizationProvider>,
    ) -> Self {
        let clock = Arc::new(ManualClock::new(NOW));
        let registry = Arc::new(MemoryRegistry::new());
        registry.insert(session(&corpus["sessions"][named]));
        let tunnels = Arc::new(MemStore::new());
        tunnels.put_token("s1", links("share", "control"));
        let keys = Arc::new(ApiKeyStore::new(clock.clone()));
        // Nothing changes when a key ends, so it is made to end when it should.
        let has_expired = change["api_key"] == "expired"; // pragma: allowlist secret
        let lives_s = if has_expired { 1 } else { 60 };
        let scopes = ["admin".to_owned()].into();
        let made = keys.create_for_tenant("acme", "k", scopes, Some(lives_s));
        let (_, key) = made.unwrap();
        let authz = Arc::new(AuthorizationService::new(provider));
        let roles = Arc::new(BrowserRoles::new(Arc::clone(&authz), false));
        let judge = SessionJudge::new(
            Arc::clone(&roles),
            Arc::clone(&authz),
            registry.clone(),
            tunnels.clone(),
            Some(Arc::clone(&keys)),
            clock.clone(),
        );
        Self {
            corpus,
            registry,
            tunnels,
            keys,
            key_id: key.key_id,
            authz,
            roles,
            clock,
            judge,
        }
    }

    fn person(&self, who: &str) -> Principal {
        let said = &self.corpus["people"][who];
        let subject = said["subject"].as_str().unwrap();
        let of_key = format!("apikey:{}", self.key_id);
        let is_key = subject == "apikey";
        let role = Role::parse(said["role"].as_str().unwrap()).unwrap();
        let mut person = Principal::new(if is_key { &of_key } else { subject }, [role]);
        person.tenant_id = text(&said["tenant"]);
        person.scopes = ["*".to_owned()].into();
        if !said["iat"].is_null() {
            person.claims.insert("iat".to_owned(), said["iat"].clone());
        }
        let signed_in = !is_key && subject != "anonymous";
        person.signed_in_until = signed_in.then_some(NOW + 60.0);
        person
    }

    /// What `who` has at `door`, if they are let in.
    async fn let_in(&self, door: Door, who: &str, link: Option<&str>) -> Option<Visit> {
        let own = self.person(who);
        let principal = match link {
            Some(link) => {
                let own = (who != "nobody").then_some(own);
                Principal::with_link(own, link_of(link))
            }
            // A server that asks for a sign-in knows nobody without a name.
            None if who == "nobody" => return None,
            None => own,
        };
        let session = self.registry.definition("s1").await.unwrap();
        let mut came = Who {
            link_token: link.map(|link| if link == "watch" { "share" } else { "control" }.into()),
            ..Who::default()
        };
        if door == Door::Terminal {
            let may = self.roles.role_for(&principal, Some(&session)).await?;
            came.only_watches = Some(may.only_watches);
            came.admission = Some(Admission {
                role: may.role,
                adhoc: false,
            });
        } else if door == Door::Reader {
            came.only_watches = Some(!self.authz.reaches(&principal, &session).await);
        }
        came.principal = Some(Arc::new(principal));
        let visit = Visit::new(0, "s1", door, came, None);
        assert!(self.judge.let_in(&visit));
        let refused = self.judge.judge(&visit).await.unwrap();
        refused.is_none().then_some(visit)
    }

    async fn change(&self, change: &Value, visit: &Visit) {
        let known = [
            "session", "links", "api_key", "viewers", "deleted", "sign_in",
        ];
        let names: Vec<_> = change.as_object().unwrap().keys().collect();
        assert!(names.iter().all(|name| known.contains(&name.as_str())));
        match change["links"].as_str() {
            Some("revoked") => drop(self.tunnels.delete_token("s1")),
            Some("rotated") => self.tunnels.put_token("s1", links("a", "b")),
            Some("expired") => {
                let mut tokens = self.tunnels.get_token("s1").unwrap();
                tokens.expires_at = self.clock.wall();
                self.tunnels.put_token("s1", tokens);
            }
            other => assert_eq!(other, None),
        }
        match change["api_key"].as_str() {
            Some("revoked") => assert!(self.keys.revoke(&self.key_id)),
            Some("expired") => self.clock.set_wall(NOW + 1.0),
            other => assert_eq!(other, None),
        }
        if change["sign_in"] == "expired" {
            let now = self.clock.wall();
            visit.note(|who| {
                let mut principal = (**who.principal.as_ref().unwrap()).clone();
                principal.signed_in_until = principal.signed_in_until.map(|_| now);
                who.principal = Some(Arc::new(principal));
            });
        }
        if change["viewers"] == "revoked" {
            let now = self.clock.wall();
            self.authz.revoke_share_viewers("s1", now, None).unwrap();
        }
        if change["deleted"] == true {
            self.registry.delete("s1").await.unwrap();
        }
        if let Some(changes) = change["session"].as_object() {
            // Not through a request, which moves none to another tenant.
            let before = self.registry.definition("s1").await.unwrap();
            let ConfigValue::Table(mut table) = before.to_value() else {
                panic!("a definition is a table");
            };
            for (field, value) in changes {
                table.insert(field.clone(), ConfigValue::from(value));
            }
            let after = ConfigValue::Table(table);
            let after = SessionDefinition::from_value(&after, &ConnectorTypes::default());
            self.registry.insert(after.unwrap());
        }
    }
}

fn links(share: &str, control: &str) -> TokenRecord {
    TokenRecord {
        share_token_hash: hash_token(share),
        control_token_hash: hash_token(control),
        expires_at: NOW + 60.0,
        ..TokenRecord::default()
    }
}

fn link_of(link: &str) -> Principal {
    let (subject, role, scope) = if link == "watch" {
        ("share:s1:viewer", Role::Viewer, "session.read")
    } else {
        ("share:s1:operator", Role::Admin, "*")
    };
    let mut principal = Principal::new(subject, [role]);
    principal.scopes.insert(scope.to_owned());
    principal.tunnel_share = link == "watch";
    principal.admin_session_scope = (link == "drive").then(|| "s1".to_owned());
    principal
}

/// A visit as the corpus describes it.
fn as_opened(visit: &Visit, door: &str, who: &str, link: Option<&str>) -> Value {
    let mut opened = json!({"door": door, "who": who, "link": link});
    let known = visit.who();
    if let Some(admission) = known.admission {
        opened["role"] = admission.role.as_str().into();
    }
    if let Some(only_watches) = known.only_watches {
        opened["only_watch"] = only_watches.into();
    }
    opened
}

fn door(name: &Value) -> Door {
    let found = DOORS.iter().find(|(known, _)| name == known);
    found.unwrap().1
}

fn link(row: &Value) -> Option<&str> {
    row["link"].as_str()
}

#[tokio::test]
async fn opened_golden() {
    let corpus = corpus();
    let mut expected = rows(&corpus, "opened", 400).iter();
    let mut id = 0;
    for session in corpus["sessions"].as_object().unwrap().keys() {
        for (name, door) in DOORS {
            for who in corpus["people"].as_object().unwrap().keys() {
                for link in LINKS {
                    let world = World::new(&corpus, session, &Value::Null);
                    let Some(visit) = world.let_in(door, who, link).await else {
                        continue;
                    };
                    let mut opened = as_opened(&visit, name, who, link);
                    opened["id"] = id.into();
                    opened["session"] = session.as_str().into();
                    assert_eq!(Some(&opened), expected.next());
                    id += 1;
                }
            }
        }
    }
    assert_eq!(expected.next(), None);
}

#[tokio::test]
async fn judged_golden() {
    let corpus = corpus();
    let opened = rows(&corpus, "opened", 400);
    let mut ended_in_all = 0;
    for row in rows(&corpus, "judged", 90) {
        let (named, change) = (row["session"].as_str().unwrap(), &row["change"]);
        let change = &corpus["changes"][change.as_str().unwrap()];
        let ended = row["ended"].as_array().unwrap().iter();
        let ended: BTreeMap<u64, &Value> = ended
            .map(|end| (end["id"].as_u64().unwrap(), end))
            .collect();
        for open in opened.iter().filter(|open| open["session"] == named) {
            let id = open["id"].as_u64().unwrap();
            let world = World::new(&corpus, named, change);
            let who = open["who"].as_str().unwrap();
            let visit = world.let_in(door(&open["door"]), who, link(open)).await;
            let visit = visit.unwrap();
            assert!(!world.judge.lost(&visit) && !world.judge.cut_off(&visit));
            world.change(change, &visit).await;
            let end = world.judge.judge(&visit).await.unwrap();
            let mut got = said(end.as_ref());
            if end.is_some() {
                got["id"] = id.into();
                ended_in_all += 1;
            }
            let expected = ended.get(&id).map_or(&Value::Null, |end| *end);
            assert_eq!(&got, expected, "{named} {change} {open}");
        }
    }
    assert!(ended_in_all > 1000, "{ended_in_all}");
}

/// A policy engine that says yes to everything until told otherwise.
struct Engine(Mutex<(Value, Value)>);

impl Engine {
    fn answer(&self, action: &str) -> Value {
        let said = self.0.lock().unwrap();
        let answer = said.0.get(action).unwrap_or(&said.1).clone();
        if answer.is_null() {
            unanswered();
        }
        answer
    }

    fn allows(&self, action: &str) -> bool {
        self.answer(action)["allow"] == true
    }
}

#[async_trait]
impl AuthorizationProvider for Engine {
    async fn capabilities_for(&self, _: &Principal) -> BTreeSet<Capability> {
        BTreeSet::new()
    }

    async fn has_capability(&self, _: &Principal, capability: Capability) -> bool {
        self.allows(capability.as_str())
    }

    async fn is_admin(&self, _: &Principal) -> bool {
        self.allows("admin")
    }

    async fn is_owner(&self, _: &Principal, _: &SessionDefinition) -> bool {
        self.allows("session.owner")
    }

    async fn can_read_session(&self, _: &Principal, _: &SessionDefinition) -> bool {
        self.allows("session.read")
    }

    async fn can_read_recording(&self, _: &Principal, _: &SessionDefinition) -> bool {
        self.allows("session.recording.read")
    }

    async fn can_create_session(&self, _: &Principal) -> bool {
        self.allows("session.control.create")
    }

    async fn can_mutate_session(
        &self,
        _: &Principal,
        _: &SessionDefinition,
        action: Capability,
    ) -> bool {
        self.allows(action.as_str())
    }

    async fn can_read_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        self.allows("profile.read")
    }

    async fn can_mutate_profile(&self, _: &Principal, _: &ConnectionProfile) -> bool {
        self.allows("profile.mutate")
    }

    async fn resolve_browser_role(&self, _: &Principal, _: &SessionDefinition) -> Role {
        let answer = self.answer("resolve_role");
        let role = answer["role"].as_str().and_then(Role::parse);
        role.unwrap_or(Role::Viewer)
    }
}

#[tokio::test]
async fn engine_golden() {
    let corpus = corpus();
    for row in rows(&corpus, "engine", 1080) {
        let open = &row["open"];
        let change = &corpus["changes"][row["change"].as_str().unwrap()];
        let yes = json!({"allow": true, "role": "operator"});
        let engine = Arc::new(Engine(Mutex::new((json!({}), yes))));
        let world = World::judged_by(&corpus, "of the operators", change, engine.clone());
        let who = open["who"].as_str().unwrap();
        let visit = world.let_in(door(&open["door"]), who, link(open)).await;
        let visit = visit.unwrap();
        let door = open["door"].as_str().unwrap();
        assert_eq!(&as_opened(&visit, door, who, link(open)), open);
        world.change(change, &visit).await;
        *engine.0.lock().unwrap() = (row["answers"].clone(), row["otherwise"].clone());
        let end = match world.judge.judge(&visit).await {
            Ok(end) => said(end.as_ref()),
            Err(NoAnswer) => "no answer".into(),
        };
        assert_eq!(end, row["end"], "{row}");
    }
}

/// A server whose tunnels are of agents at certain addresses.
fn server() -> AppState {
    let mut config = UtermServerConfig::default();
    config.tunnel.ip_binding = true;
    config.auth.worker_bearer_token = Some(Secret::from("every worker"));
    let clock = Arc::new(ManualClock::new(NOW));
    let core = ServerCore::new(&config, clock, |_| {}).unwrap();
    let server = ServerBuilder::new(config, core, Arc::new(MemoryRegistry::new()));
    server.test_mode(false).build().state().clone()
}

#[tokio::test]
async fn agents_golden() {
    let corpus = corpus();
    for row in rows(&corpus, "agents", 16) {
        let state = server();
        let judge = &state.visits.judge;
        let is_own = row["came_with"] == "tunnel";
        let agent = Visit::new(0, "s1", Door::Agent, Who::default(), None);
        agent.note(|who| {
            who.principal = Some(Arc::new(Principal::new("worker", [])));
            who.agent_token = is_own.then(|| "run".to_owned());
        });
        assert_eq!(judge.let_in(&agent), is_own);
        assert!(!judge.cut_off(&agent));
        assert!(judge.good_for_s(&agent, NOW).is_infinite());
        // Revoked, there is no record of them; whoever came with the token for
        // every worker would be let in still.
        let kept = &row["tokens"];
        if !kept.is_null() {
            let ends = kept["expires_in_s"].as_f64();
            let tokens = TokenRecord {
                worker_token_hash: hash_token(kept["worker"].as_str().unwrap()),
                expires_at: ends.map_or(f64::INFINITY, |ends| NOW + ends),
                issued_ip: text(&kept["issued_to"]),
                ..TokenRecord::default()
            };
            state.tunnels.put_token("s1", tokens);
        }
        let presented = if is_own { "run" } else { "every worker" };
        let request =
            AuthRequest::default().with_header("authorization", &format!("Bearer {presented}"));
        let request = request.with_source_ip("192.0.2.7".parse().unwrap());
        let let_in = agent_of(&state, "s1", &request);
        assert_eq!(json!(let_in.is_some()), row["let_in"], "{row}");
        let own = Agent::Own("run".to_owned());
        assert!(let_in.is_none_or(|agent| (agent == own) == is_own));
        if is_own {
            let end = judge.judge(&agent).await.unwrap();
            let cause = end.map(|end| named(end.cause));
            assert_eq!(json!(cause), row["as"], "{row}");
            assert_eq!(judge.lost(&agent), cause.is_some());
        } else {
            assert!(row["as"].is_null());
        }
    }
}

#[tokio::test]
async fn forgotten_golden() {
    for row in rows(&corpus(), "forgotten", 15) {
        let state = server();
        let ends = row["expires_in_s"].as_f64();
        let tokens = TokenRecord {
            expires_at: ends.map_or(f64::INFINITY, |ends| NOW + ends),
            ..TokenRecord::default()
        };
        state.tunnels.put_token("s1", tokens);
        let _terminal = state.visits.open("s1", Door::Terminal);
        let agent = (!row["agent"].is_null()).then(|| state.visits.open("s1", Door::Agent));
        if let Some(agent) = &agent {
            let own = (row["agent"] == "tunnel").then(|| "run".to_owned());
            agent.note(|who| who.agent_token = own);
        }
        sweep_once(&state);
        let is_forgotten = state.tunnels.get_token("s1").is_none();
        assert_eq!(json!(is_forgotten), row["forgotten"], "{row}");
        // Once the agent is gone nothing keeps them.
        drop(agent);
        sweep_once(&state);
        let ended = ends.is_some_and(|ends| ends < 0.0);
        assert_eq!(state.tunnels.get_token("s1").is_none(), ended, "{row}");
    }
}

#[test]
fn expiry_during_check_golden() {
    let corpus = corpus();
    let world = World::new(&corpus, "public", &Value::Null);
    for row in rows(&corpus, "expiry_during_check", 6) {
        let started = row["started_s"].as_f64().unwrap();
        world.clock.set_wall(started);
        let mut principal = Principal::new("alice", []);
        principal.signed_in_until = row["expires_s"].as_f64();
        let visit = Visit::new(0, "s1", Door::Reader, Who::default(), None);
        visit.note(|who| who.principal = Some(Arc::new(principal)));
        world.clock.set_wall(row["finished_s"].as_f64().unwrap());
        let wait = sooner(RECHECK_EVERY, world.judge.good_for_s(&visit, started));
        assert_eq!(wait.as_secs(), row["wait_s"].as_u64().unwrap(), "{row}");
    }
}

#[test]
fn newer_sign_ins_golden() {
    let principal = |said: &Value| {
        let mut principal = Principal::new(said["subject"].as_str().unwrap(), []);
        principal.tenant_id = text(&said["tenant"]);
        principal.signed_in_until = said["good_until"].as_f64();
        if !said["issuer"].is_null() {
            let issuer = said["issuer"].clone();
            principal.claims.insert("iss".to_owned(), issuer);
        }
        principal
    };
    for row in rows(&corpus(), "newer_sign_ins", 12) {
        let carries = principal(&row["newer"]).outlasts(&principal(&row["before"]));
        assert_eq!(json!(carries), row["carries"], "{row}");
    }
}
