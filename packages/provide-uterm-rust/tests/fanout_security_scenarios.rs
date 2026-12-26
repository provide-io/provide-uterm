// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `spec/fanout_security_scenarios.json` on this server: who may send to a
//! group, and what of it arrives.

#![cfg(test)]

mod scenario_support;
mod server_support;

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use provide_uterm::fanout::{
    FanOutAuthorizer, FanOutController, FanOutControllerConfig, FanOutGroup, FanOutHub,
    FanOutPolicyGate, FanOutResult, FanOutStore as _, InMemoryFanOutStore,
};
use provide_uterm::hub::{
    new_real_clock, ApprovalRequest, ApprovalStatus, Event, EventBus, EventBusOptions, HubError,
    InMemoryApprovalStore, PolicyAction, PolicyContext, PolicyDecision, PolicyGateError, TermHub,
    TermHubConfig,
};
use provide_uterm::people::identity_in;
use provide_uterm::server::{MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{
    anonymous, AuthorizationProvider, AuthorizationService, Capability, LocalAuthorizationProvider,
    Principal, Role,
};
use provide_uterm::serverconfig::{ConnectionProfile, SessionDefinition};
use scenario_support::{string, strings, Contract};
use serde_json::{json, Map, Value};
use server_support::{object, session, token, Reply, TestServer};

/// The time a member has when the scenario does not say: so long that the
/// clock decides nothing. An answer ends on silence, so it costs nothing.
const MAX_RESPONSE_MS: i64 = 5_000;

/// The hub, whose workers answer as the scenario says.
struct Stage {
    hub: TermHub,
    workers: Value,
    delivered: Mutex<Vec<String>>,
    observers: Mutex<Vec<String>>,
}

#[async_trait]
impl FanOutHub for Stage {
    async fn session_tenant(&self, _: &str) -> Option<String> {
        None
    }

    async fn send_worker(&self, worker_id: &str, _: &Event) -> bool {
        if !strings(&self.workers["accepted_members"]).contains(&worker_id.to_owned()) {
            return false;
        }
        self.delivered.lock().unwrap().push(worker_id.to_owned());
        let output = self.workers["immediate_output"][worker_id].as_str();
        let event = json!({"type": "term", "data": {"data": output.unwrap_or("ok")}});
        let bus = self.hub.event_bus().unwrap();
        bus.enqueue(worker_id, &object(event));
        true
    }

    async fn broadcast(&self, worker_id: &str, frame: &Event) -> Result<(), HubError> {
        if frame["type"] == "fanout_input" {
            self.observers.lock().unwrap().push(worker_id.to_owned());
        }
        Ok(())
    }

    fn event_bus(&self) -> Option<&EventBus> {
        self.hub.event_bus().map(AsRef::as_ref)
    }

    fn approvals(&self) -> &InMemoryApprovalStore {
        self.hub.approvals()
    }

    async fn output_for(
        &self,
        worker_id: &str,
        output: String,
        reader: &Principal,
    ) -> Result<String, PolicyGateError> {
        self.hub.output_for(worker_id, output, reader).await
    }

    async fn announce_hold(&self, held: &ApprovalRequest) {
        self.hub.announce_fanout_hold(held).await;
    }

    async fn announce_outcome(
        &self,
        held: &ApprovalRequest,
        status: ApprovalStatus,
        detail: Option<&str>,
    ) {
        self.hub.announce_outcome(held, status, detail).await;
    }

    fn append_event(&self, worker_id: &str, event_type: &str, data: Event) {
        self.hub.append_event(worker_id, event_type, data);
    }
}

/// Who the controller lets read what.
struct Members(HashSet<String>);

#[async_trait]
impl FanOutAuthorizer for Members {
    async fn is_global_admin(&self, principal: &Principal) -> bool {
        principal.roles.contains(&Role::Admin) && principal.admin_session_scope.is_none()
    }

    async fn can_type_in(&self, _: &Principal, worker_id: &str) -> bool {
        self.0.contains(worker_id)
    }
}

struct Policy(PolicyDecision);

#[async_trait]
impl FanOutPolicyGate for Policy {
    async fn intercept_fanout(
        &self,
        _: &str,
        _: &PolicyContext,
        _: &str,
    ) -> Result<PolicyDecision, PolicyGateError> {
        Ok(self.0.clone())
    }
}

fn policy(action: &str) -> Policy {
    let mut decision = PolicyDecision::new(match action {
        "allow" => PolicyAction::Allow,
        "deny" => PolicyAction::Deny,
        "hold_release" => PolicyAction::Hold,
        other => panic!("no such policy: {other}"),
    });
    decision.reason = (action == "deny").then(|| "policy_denied".to_owned());
    Policy(decision)
}

const LOCAL: LocalAuthorizationProvider = LocalAuthorizationProvider;

/// The server's rules, except that the scenario says who may read a session.
struct Reads(HashSet<String>);

#[async_trait]
impl AuthorizationProvider for Reads {
    async fn capabilities_for(&self, principal: &Principal) -> BTreeSet<Capability> {
        LOCAL.capabilities_for(principal).await
    }

    async fn has_capability(&self, principal: &Principal, capability: Capability) -> bool {
        LOCAL.has_capability(principal, capability).await
    }

    async fn is_admin(&self, principal: &Principal) -> bool {
        LOCAL.is_admin(principal).await
    }

    async fn is_owner(&self, principal: &Principal, session: &SessionDefinition) -> bool {
        LOCAL.is_owner(principal, session).await
    }

    async fn can_read_session(&self, _: &Principal, session: &SessionDefinition) -> bool {
        self.0.contains(&session.session_id)
    }

    async fn can_read_recording(&self, _: &Principal, _: &SessionDefinition) -> bool {
        false
    }

    async fn can_create_session(&self, principal: &Principal) -> bool {
        LOCAL.can_create_session(principal).await
    }

    async fn can_mutate_session(
        &self,
        _: &Principal,
        _: &SessionDefinition,
        _: Capability,
    ) -> bool {
        false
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

/// The members of `visibility[name]` that stay readable.
fn readable(input: &Value, name: &str) -> HashSet<String> {
    let visibility = &input["visibility"];
    let named = visibility.get(name);
    let named = named.unwrap_or(&visibility["readable_members"]);
    let revoked = strings(&visibility["revoke_before_send"]);
    let members = strings(named).into_iter();
    members.filter(|id| !revoked.contains(id)).collect()
}

fn group(input: &Value) -> FanOutGroup {
    let group = &input["group"];
    // The scenarios know no tenants.
    let person = |name: &str| identity_in(None, name);
    let grants = strings(&group["grants"]);
    FanOutGroup {
        created_by: person(string(&group["creator"])),
        grants: grants.iter().map(|name| person(name)).collect(),
        quiesce_ms: 1,
        max_response_ms: MAX_RESPONSE_MS,
        ..FanOutGroup::new(
            string(&group["id"]),
            "fixture-group",
            strings(&group["members"]),
            1.0,
        )
    }
}

/// The bus of a scenario. A worker that never stops talking is stated, not
/// raced against the collector: it always has more to say.
fn bus(input: &Value) -> Arc<EventBus> {
    let talking = input["workers"]["continuous_output"] == json!(true);
    let accepted = strings(&input["workers"]["accepted_members"]);
    Arc::new(EventBus::new(EventBusOptions {
        pending_override: talking.then(|| {
            let more = move |id: &str| accepted.iter().any(|a| a == id).then_some(1_usize);
            Arc::new(more) as Arc<dyn Fn(&str) -> Option<usize> + Send + Sync>
        }),
        ..EventBusOptions::default()
    }))
}

/// The controller with the scenario's group, on the workers of `hub`.
fn controller(input: &Value, hub: TermHub) -> (FanOutController, Arc<Stage>) {
    let stage = Arc::new(Stage {
        hub,
        workers: input["workers"].clone(),
        delivered: Mutex::default(),
        observers: Mutex::default(),
    });
    let members = Members(readable(input, "controller_readable_members"));
    let wired = input["omit_authorizers"] != json!(true);
    let config = FanOutControllerConfig {
        authorizer: wired.then(|| Arc::new(members) as Arc<dyn FanOutAuthorizer>),
        policy_gate: Some(Arc::new(policy(string(&input["policy"]["action"])))),
        allow_unknown_members: input["group"]["allow_unknown_members"] == json!(true),
        ..FanOutControllerConfig::default()
    };
    let controller = FanOutController::new(stage.clone(), config);
    let group = group(input);
    let creator = group.created_by.clone();
    controller.create_group(group, &creator).unwrap();
    (controller, stage)
}

/// What a scenario ended in, before anything was sent.
fn nothing(input: &Value, status: u16, error: Option<&str>) -> Value {
    json!({
        "status_code": status, "error": error, "approval_required": false, "approval_id": null,
        "command": input["command"], "delivered_workers": [], "observer_notifications": [],
        "failed_members": [], "output": {},
    })
}

/// What a dispatch ended in.
fn dispatched(status: u16, result: &Value, stage: &Stage) -> Value {
    let rows = result["results"].as_array().unwrap().iter();
    let output: Map<String, Value> = rows
        .filter(|row| row["ok"] == json!(true) && !row["output_delta"].is_null())
        .map(|row| {
            let id = string(&row["worker_id"]).to_owned();
            (id, row["output_delta"].clone())
        })
        .collect();
    let held = !result["approval_id"].is_null();
    json!({
        "status_code": status, "error": result["error"],
        "approval_required": result["approval_required"],
        "approval_id": held.then_some("approval"),
        "command": result["command"],
        "delivered_workers": *stage.delivered.lock().unwrap(),
        "observer_notifications": *stage.observers.lock().unwrap(),
        "failed_members": result["failed_sessions"], "output": output,
    })
}

fn payload(result: &FanOutResult) -> Value {
    Value::Object(result.to_payload())
}

/// The contract's name for a refusal. One it does not know stays as it is.
fn refusal(reply: &Reply) -> Option<String> {
    if reply.status < 400 {
        return None;
    }
    let body = reply.json();
    let message = body.get("error").or_else(|| body.get("detail"));
    let message = message.and_then(Value::as_str).unwrap_or_default();
    let known = [
        ("admin", "global_admin_required"),
        ("unknown fan-out", "unknown_member"),
        ("no read access", "member_read_forbidden"),
        ("authorization", "authorization_unavailable"),
    ];
    let known = known.iter().find(|(part, _)| message.contains(part));
    Some(match known {
        _ if reply.status == 401 => "authentication_required".to_owned(),
        Some((_, name)) => (*name).to_owned(),
        None => message.to_owned(),
    })
}

/// A server with the scenario's sessions, rules and controller.
async fn serve(input: &Value) -> (TestServer, Arc<Stage>) {
    let config = server_support::config();
    let bus = bus(input);
    let core = ServerCore::new(&config, new_real_clock(), |hub| hub.event_bus = Some(bus));
    let mut core = core.unwrap();
    let reads = Reads(readable(input, "readable_members"));
    core.authz = Arc::new(AuthorizationService::new(Arc::new(reads)));
    let (controller, stage) = controller(input, core.hub.clone());
    let registry = Arc::new(MemoryRegistry::new());
    let visibility = &input["visibility"];
    for list in ["registered_members", "readable_members"] {
        for id in strings(&visibility[list]) {
            registry.insert(session(&id, None, "public"));
        }
    }
    let sessions = Arc::<MemoryRegistry>::clone(&registry);
    let builder = ServerBuilder::new(config, core, sessions).fanout(controller);
    let server = TestServer::run(builder.test_mode(false).build(), registry).await;
    (server, stage)
}

async fn over_rest(input: &Value) -> Value {
    let (server, stage) = serve(input).await;
    let actor = &input["actor"];
    let caller = if actor["authenticated"] == json!(true) {
        token(
            string(&actor["subject"]),
            string(&actor["roles"][0]),
            json!({}),
        )
    } else {
        String::new()
    };
    let groups = "/api/fanout/groups";
    let seen = if input["operation"] == "create" {
        let body = json!({"name": "fixture-group", "worker_ids": input["group"]["members"]});
        let reply = server.send("POST", groups, &caller, Some(&body)).await;
        nothing(input, reply.status, refusal(&reply).as_deref())
    } else {
        let path = format!("{groups}/{}/send", string(&input["group"]["id"]));
        let body = json!({"data": input["command"], "max_response_ms": input["max_response_ms"]});
        let reply = server.send("POST", &path, &caller, Some(&body)).await;
        if reply.status == 200 {
            sent(input, &server, &reply, &stage).await
        } else {
            nothing(input, reply.status, refusal(&reply).as_deref())
        }
    };
    server.stop().await;
    seen
}

/// What was sent, after an approval if it needed one.
async fn sent(input: &Value, server: &TestServer, reply: &Reply, stage: &Stage) -> Value {
    let answer = reply.json();
    let held = answer["approval_id"].as_str();
    let (true, Some(id)) = (input["surface"] == "rest_release", held) else {
        return dispatched(reply.status, &answer, stage);
    };
    assert_eq!(*stage.delivered.lock().unwrap(), Vec::<String>::new());
    let fanout = &server.server.state().fanout;
    let released = fanout.resolve_approval(id, true, "somebody else").await;
    let mut result = payload(&released.unwrap().result.unwrap());
    for field in ["approval_required", "approval_id"] {
        result[field] = answer[field].clone();
    }
    dispatched(reply.status, &result, stage)
}

async fn on_the_controller(input: &Value) -> Value {
    let hub = TermHub::new(TermHubConfig {
        event_bus: Some(bus(input)),
        ..TermHubConfig::default()
    });
    let (controller, stage) = controller(input, hub.unwrap());
    let actor = &input["actor"];
    let caller = if actor["authenticated"] == json!(true) {
        let roles = strings(&actor["roles"]);
        let roles = roles.iter().map(|role| Role::parse(role).unwrap());
        Principal::new(string(&actor["subject"]), roles)
    } else {
        anonymous()
    };
    let (id, command) = (string(&input["group"]["id"]), string(&input["command"]));
    let longest = input["max_response_ms"].as_i64();
    let result = controller.send(id, command, &caller, None, longest).await;
    let error = result.error.as_deref().unwrap_or_default();
    if error.contains("authorization") {
        return nothing(input, 403, Some("authorization_unavailable"));
    }
    dispatched(200, &payload(&result), &stage)
}

/// The store hands out copies, and shares a group in one step.
fn in_the_store(input: &Value) -> Value {
    let store = InMemoryFanOutStore::new();
    let original = group(input);
    let (id, creator) = (original.group_id.as_str(), original.created_by.as_str());
    store.save(original.clone());
    if input["operation"] == "store_atomic_update" {
        let grants = strings(&input["concurrent_grants"]);
        std::thread::scope(|scope| {
            for grantee in &grants {
                scope.spawn(|| assert!(store.grant_access(id, grantee, creator)));
            }
        });
        let shared: BTreeSet<_> = store.get(id).unwrap().grants.into_iter().collect();
        let wanted: BTreeSet<_> = original.grants.iter().chain(&grants).cloned().collect();
        assert_eq!(shared, wanted);
        return nothing(input, 200, None);
    }
    let intruder = string(&input["mutation_member"]);
    let listed = store.list_for_principal(creator);
    for mut copy in listed.into_iter().chain(store.get(id)) {
        copy.worker_ids.push(intruder.to_owned());
        copy.grants.push("mutated".to_owned());
        "mutated".clone_into(&mut copy.created_by);
        assert_eq!(store.get(id).as_ref(), Some(&original));
    }
    nothing(input, 200, None)
}

#[tokio::test]
async fn fanout_security_scenarios() {
    let contract = Contract::load("fanout_security_scenarios", "FANOUT_SECURITY_SCENARIO");
    let mut observations = Vec::new();
    for scenario in contract.scenarios() {
        let input = &scenario["input"];
        let seen = match string(&input["surface"]) {
            "rest" | "rest_release" => over_rest(input).await,
            "controller" => on_the_controller(input).await,
            "store" => in_the_store(input),
            other => panic!("no such surface: {other}"),
        };
        observations.push(contract.observe(scenario, seen));
    }
    contract.report(&observations);
}
