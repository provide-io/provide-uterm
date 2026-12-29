// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Groups, dispatch and collection (Go `controller_test.go`,
//! `collector_test.go`, `cutshort_test.go`).

#![cfg(test)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use provide_uterm::fanout::{
    Capture, FanOutAuthorizer, FanOutController, FanOutControllerConfig, FanOutGroup, FanOutHub,
    FanOutResult, FanOutStore as _, GroupRejected, InMemoryFanOutStore, MAX_GROUPS,
};
use provide_uterm::hub::{
    ApprovalRequest, ApprovalStatus, Event, EventBus, EventBusOptions, HubError,
    InMemoryApprovalStore, ManualClock, PolicyGateError, MAX_EXPECT_REGEX_LEN,
};
use provide_uterm::serverauth::{anonymous, Principal, Role};
use serde_json::{json, Value};
use tokio::time::Instant;

#[derive(Default)]
struct Authorizer {
    denied: Mutex<HashSet<String>>,
    checked: Mutex<Vec<String>>,
}

#[async_trait]
impl FanOutAuthorizer for Authorizer {
    async fn is_global_admin(&self, principal: &Principal) -> bool {
        principal.roles.contains(&Role::Admin) && principal.admin_session_scope.is_none()
    }

    async fn can_type_in(&self, _: &Principal, worker_id: &str) -> bool {
        self.checked.lock().unwrap().push(worker_id.to_owned());
        !self.denied.lock().unwrap().contains(worker_id)
    }
}

type OnSend = Box<dyn Fn(&EventBus, &str) + Send + Sync>;

/// A hub whose connected workers answer as told.
struct FakeHub {
    bus: Option<EventBus>,
    connected: Vec<&'static str>,
    /// This worker takes 250 ms to refuse.
    slow: Option<&'static str>,
    /// The output policy has no answer for this worker.
    unreadable: Option<&'static str>,
    on_send: OnSend,
    sends: Mutex<Vec<(String, Event)>>,
    broadcasts: Mutex<Vec<(String, Event)>>,
    approvals: InMemoryApprovalStore,
}

impl FakeHub {
    fn new(bus: Option<EventBusOptions>, connected: &[&'static str], on_send: OnSend) -> Self {
        Self {
            bus: bus.map(EventBus::new),
            connected: connected.to_vec(),
            slow: None,
            unreadable: None,
            on_send,
            sends: Mutex::default(),
            broadcasts: Mutex::default(),
            approvals: InMemoryApprovalStore::new(Arc::new(ManualClock::new(1234.5))),
        }
    }

    fn sent_to(&self) -> Vec<String> {
        let sends = self.sends.lock().unwrap();
        sends.iter().map(|(id, _)| id.clone()).collect()
    }
}

#[async_trait]
impl FanOutHub for FakeHub {
    async fn session_tenant(&self, _: &str) -> Option<String> {
        None
    }

    async fn send_worker(&self, worker_id: &str, frame: &Event) -> bool {
        let call = (worker_id.to_owned(), frame.clone());
        self.sends.lock().unwrap().push(call);
        if self.slow == Some(worker_id) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            return false;
        }
        if let Some(bus) = &self.bus {
            (self.on_send)(bus, worker_id);
        }
        self.connected.contains(&worker_id)
    }

    async fn broadcast(&self, worker_id: &str, frame: &Event) -> Result<(), HubError> {
        let call = (worker_id.to_owned(), frame.clone());
        self.broadcasts.lock().unwrap().push(call);
        // The command goes out whether or not its browsers hear of it.
        Err(HubError::Timeout)
    }

    fn event_bus(&self) -> Option<&EventBus> {
        self.bus.as_ref()
    }

    fn approvals(&self) -> &InMemoryApprovalStore {
        &self.approvals
    }

    async fn output_for(
        &self,
        worker_id: &str,
        output: String,
        reader: &Principal,
    ) -> Result<String, PolicyGateError> {
        if self.unreadable == Some(worker_id) {
            return Err(PolicyGateError("the policy did not say".to_owned()));
        }
        Ok(output.replace("SECRET", &reader.subject_id))
    }

    async fn announce_hold(&self, _: &ApprovalRequest) {}

    async fn announce_outcome(&self, _: &ApprovalRequest, _: ApprovalStatus, _: Option<&str>) {}

    fn append_event(&self, _: &str, _: &str, _: Event) {}
}

fn event(kind: &str, key: &str, text: &str) -> Event {
    match json!({"type": kind, "data": {key: text}}) {
        Value::Object(map) => map,
        _ => Event::new(),
    }
}

fn term(bus: &EventBus, worker_id: &str, text: &str) {
    bus.enqueue(worker_id, &event("term", "data", text));
}

/// Every worker answers with what the table says.
fn answers(table: &'static [(&'static str, &'static str)]) -> OnSend {
    Box::new(move |bus, id| {
        for (_, text) in table.iter().filter(|(worker, _)| *worker == id) {
            term(bus, id, text);
        }
    })
}

fn silent() -> OnSend {
    Box::new(|_, _| {})
}

fn admin(subject: &str) -> Principal {
    Principal::new(subject, [Role::Admin])
}

struct Rig {
    hub: Arc<FakeHub>,
    authorizer: Arc<Authorizer>,
    controller: FanOutController,
}

impl Rig {
    fn new(hub: FakeHub) -> Self {
        let hub = Arc::new(hub);
        let authorizer = Arc::new(Authorizer::default());
        let config = FanOutControllerConfig {
            authorizer: Some(authorizer.clone()),
            clock: Arc::new(ManualClock::new(1234.5)),
            ..FanOutControllerConfig::default()
        };
        let controller = FanOutController::new(hub.clone(), config);
        Self {
            hub,
            authorizer,
            controller,
        }
    }

    /// A rig with group `g1` of `admin`.
    fn with_group(hub: FakeHub, members: &[&str], change: impl FnOnce(&mut FanOutGroup)) -> Self {
        let rig = Self::new(hub);
        let mut group = group(members);
        change(&mut group);
        rig.controller.create_group(group, "/admin").unwrap();
        rig
    }

    async fn send(&self, command: &str) -> FanOutResult {
        self.controller
            .send("g1", command, &admin("admin"), None, None)
            .await
    }
}

fn group(members: &[&str]) -> FanOutGroup {
    let members = members.iter().map(|&m| m.to_owned()).collect();
    FanOutGroup {
        quiesce_ms: 40,
        max_response_ms: 5000,
        ..FanOutGroup::new("g1", "test-group", members, 1.0)
    }
}

fn sequential(group: &mut FanOutGroup) {
    group.mode = "sequential".to_owned();
}

fn outputs(result: &FanOutResult) -> Vec<Option<&str>> {
    let results = result.results.iter();
    results.map(|r| r.output_delta.as_deref()).collect()
}

fn oks(result: &FanOutResult) -> Vec<bool> {
    result.results.iter().map(|r| r.ok).collect()
}

const BUS: fn() -> Option<EventBusOptions> = || Some(EventBusOptions::default());

// -- Groups -----------------------------------------------------------------

#[tokio::test]
async fn groups_are_made_shared_listed_and_deleted() {
    let rig = Rig::new(FakeHub::new(None, &[], silent()));
    let controller = &rig.controller;
    let mut group = group(&["w1"]);
    "somebody else".clone_into(&mut group.created_by);
    assert_eq!(controller.create_group(group, "alice").unwrap(), "g1");
    assert_eq!(
        controller.get_group("g1", "alice").unwrap().created_by,
        "alice"
    );
    assert!(controller.get_group("g1", "bob").is_none());
    assert_eq!(controller.list_groups("bob").len(), 0);

    assert!(!controller.grant_access("g1", "bob", "bob"));
    assert!(!controller.grant_access("missing", "bob", "alice"));
    assert!(controller.grant_access("g1", "bob", "alice"));
    assert!(controller.grant_access("g1", "bob", "alice"));
    assert_eq!(controller.get_group("g1", "bob").unwrap().grants, ["bob"]);
    assert_eq!(controller.list_groups("bob").len(), 1);

    controller.delete_group("g1", "carol");
    controller.delete_group("missing", "alice");
    assert!(controller.get_group("g1", "alice").is_some());
    controller.delete_group("g1", "alice");
    assert!(controller.get_group("g1", "alice").is_none());
}

#[tokio::test]
async fn refused_groups_say_why() {
    let store = Arc::new(InMemoryFanOutStore::new());
    let config = FanOutControllerConfig {
        max_group_size: 2,
        store: store.clone(),
        ..FanOutControllerConfig::default()
    };
    let hub = Arc::new(FakeHub::new(None, &[], silent()));
    let controller = FanOutController::new(hub, config);
    let error = controller.create_group(group(&["1", "2", "3"]), "a");
    assert_eq!(error.unwrap_err().to_string(), "Group size 3 exceeds max 2");
    for (pattern, want) in [
        ("a".repeat(MAX_EXPECT_REGEX_LEN + 1), "too long"),
        ("(unterminated".to_owned(), "invalid"),
        ("(a+)+$".to_owned(), "unsafe"),
    ] {
        let mut group = group(&["w1"]);
        group.error_pattern = Some(pattern);
        let error = controller.create_group(group, "a").unwrap_err();
        assert!(matches!(error, GroupRejected::Pattern(_)), "{error:?}");
        assert!(error.to_string().contains(want), "{error}");
    }
    assert_eq!(store.count(), 0);
    for i in 0..MAX_GROUPS {
        store.save(FanOutGroup::new(i.to_string(), "", vec![], 0.0));
    }
    let error = controller.create_group(group(&["w1"]), "a").unwrap_err();
    assert_eq!(error, GroupRejected::TooMany);
}

// -- Who may send -----------------------------------------------------------

#[tokio::test]
async fn nothing_is_sent_for_a_caller_who_may_not() {
    let hub = FakeHub::new(BUS(), &["w1"], silent());
    let rig = Rig::with_group(hub, &["w1"], |_| {});
    let mut scoped = admin("admin");
    scoped.admin_session_scope = Some("w1".to_owned());
    let missing = "authenticated principal required";
    let not_admin = "global admin role required";
    for (principal, want) in [
        (admin(""), missing),
        (anonymous(), missing),
        (Principal::new("admin", [Role::Viewer]), not_admin),
        (scoped, not_admin),
        (admin("bob"), "fan-out group not found"),
    ] {
        let result = rig.controller.send("g1", "id\n", &principal, None, None);
        let result = result.await;
        assert_eq!(result.error.as_deref(), Some(want), "{principal:?}");
        assert_eq!(result.results.len(), 0);
        assert_eq!((result.group_id.as_str(), result.sent_at), ("g1", 1234.5));
        assert_eq!(
            (result.command.as_str(), result.send_id.len()),
            ("id\n", 32)
        );
    }
    assert_eq!(rig.hub.sent_to().len(), 0);
    assert!(rig.hub.broadcasts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn without_an_authorizer_nothing_is_sent() {
    let hub = Arc::new(FakeHub::new(BUS(), &["w1"], silent()));
    let controller = FanOutController::new(hub.clone(), FanOutControllerConfig::default());
    assert!(!controller.authorization_ready());
    assert!(!controller.allow_unknown_members());
    controller.create_group(group(&["w1"]), "/admin").unwrap();
    let caller = admin("admin");
    let result = controller.send("g1", "id\n", &caller, None, None);
    assert_eq!(
        result.await.error.as_deref(),
        Some("fan-out authorization is unavailable")
    );
    assert_eq!(hub.sent_to().len(), 0);
    assert!(Rig::new(FakeHub::new(None, &[], silent()))
        .controller
        .authorization_ready());
}

#[tokio::test(start_paused = true)]
async fn members_are_checked_at_each_send() {
    let hub = FakeHub::new(BUS(), &["w1", "w2", "outside"], silent());
    let rig = Rig::with_group(hub, &["w1", "w2"], |_| {});
    assert_eq!(oks(&rig.send("id\n").await), [true, true]);
    assert_eq!(*rig.authorizer.checked.lock().unwrap(), ["w1", "w2"]);

    let revoked = "w1".to_owned();
    rig.authorizer.denied.lock().unwrap().insert(revoked);
    let result = rig.send("id\n").await;
    assert_eq!(result.failed_sessions, ["w1"]);
    let order: Vec<_> = result.results.iter().map(|r| &*r.worker_id).collect();
    assert_eq!(order, ["w2", "w1"], "refused members come last");
    assert_eq!(rig.hub.sent_to(), ["w1", "w2", "w2"]);
    assert_eq!(rig.hub.broadcasts.lock().unwrap().len(), 3);
}

// -- Dispatch ---------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn both_modes_hear_an_immediate_answer_and_report_the_unreachable() {
    for change in [|_: &mut FanOutGroup| {}, sequential] {
        let on_send = answers(&[("w1", "out1"), ("w3", "out3")]);
        let hub = FakeHub::new(BUS(), &["w1", "w3"], on_send);
        let rig = Rig::with_group(hub, &["w1", "w2", "w3"], change);
        let result = rig.send("cmd\n").await;
        assert_eq!(outputs(&result), [Some("out1"), None, Some("out3")]);
        assert_eq!(oks(&result), [true, false, true]);
        assert_eq!(result.failed_sessions, ["w2"]);
        assert_eq!(result.error, None);
        assert_eq!(rig.hub.sent_to(), ["w1", "w2", "w3"]);
        for (_, frame) in rig.hub.sends.lock().unwrap().iter() {
            let want = json!({"type": "input", "data": "cmd\n", "ts": 1234.5});
            assert_eq!(Value::Object(frame.clone()), want);
        }
        for id in ["w1", "w2", "w3"] {
            let bus = rig.hub.bus.as_ref().unwrap();
            assert_eq!(bus.subscriber_count(id), 0, "{id}");
        }
    }
}

#[tokio::test]
async fn observers_are_told_where_the_input_is_from() {
    let hub = FakeHub::new(None, &[], silent());
    let rig = Rig::with_group(hub, &["wa", "wb"], |_| {});
    let result = rig.send("uptime\n").await;
    let broadcasts = rig.hub.broadcasts.lock().unwrap();
    let ids: Vec<_> = broadcasts.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["wa", "wb"]);
    for (_, frame) in broadcasts.iter() {
        let want = json!({
            "type": "fanout_input", "group_id": "g1", "send_id": result.send_id,
            "command": "uptime\n", "from_principal": "admin",
        });
        assert_eq!(Value::Object(frame.clone()), want);
    }
}

#[tokio::test(start_paused = true)]
async fn each_members_time_starts_when_it_took_the_input() {
    let mut hub = FakeHub::new(BUS(), &["fast"], answers(&[("fast", "fast-output")]));
    hub.slow = Some("blocked");
    let rig = Rig::with_group(hub, &["fast", "blocked"], |_| {});
    let send = |quiesce, max| {
        let (controller, admin) = (&rig.controller, admin("admin"));
        async move { controller.send("g1", "id\n", &admin, quiesce, max).await }
    };
    let result = send(Some(1000), Some(40)).await;
    assert_eq!(outputs(&result), [Some("fast-output"), None]);
    assert!(result.results[0].ok, "quiet when its time ran out");
    let elapsed = result.results[0].elapsed_ms;
    assert!((40..=45).contains(&elapsed), "{elapsed}");
}

/// An answer the output policy does not judge is not shown, and judges nothing.
#[tokio::test(start_paused = true)]
async fn an_answer_nobody_may_vouch_for_is_withheld() {
    for change in [|_: &mut FanOutGroup| {}, sequential] {
        let on_send = answers(&[("w1", "SECRET"), ("w2", "a SECRET")]);
        let mut hub = FakeHub::new(BUS(), &["w1", "w2"], on_send);
        hub.unreadable = Some("w1");
        let rig = Rig::with_group(hub, &["w1", "w2"], |group| {
            group.stop_on_first_error = true;
            group.error_pattern = Some("^SECRET".to_owned());
            change(group);
        });
        let result = rig.send("id\n").await;
        assert_eq!(outputs(&result), [None, Some("a admin")]);
        assert_eq!(result.failed_sessions, ["w1"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_member_that_cannot_be_heard_is_not_sent_to() {
    for change in [|_: &mut FanOutGroup| {}, sequential] {
        let options = EventBusOptions {
            max_subscribers_per_worker: 1,
            ..EventBusOptions::default()
        };
        let hub = FakeHub::new(Some(options), &["w1", "w2"], silent());
        let rig = Rig::with_group(hub, &["w1", "w2"], change);
        let bus = rig.hub.bus.as_ref().unwrap();
        let _occupied = bus.watch("w1", None, None).unwrap();
        let result = rig.send("id\n").await;
        assert_eq!(rig.hub.sent_to(), ["w2"]);
        assert_eq!(rig.hub.broadcasts.lock().unwrap().len(), 1);
        assert_eq!(outputs(&result), [None, Some("")]);
        assert_eq!(result.failed_sessions, ["w1"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_cut_short_answer_is_a_failure_with_what_there_was() {
    for change in [|_: &mut FanOutGroup| {}, sequential] {
        let options = EventBusOptions {
            pending_override: Some(Arc::new(|id| (id == "w1").then_some(3))),
            ..EventBusOptions::default()
        };
        let on_send = answers(&[("w1", "out-w1"), ("w2", "out-w2")]);
        let hub = FakeHub::new(Some(options), &["w1", "w2"], on_send);
        let rig = Rig::with_group(hub, &["w1", "w2"], change);
        let result = rig.send("cmd\n").await;
        assert_eq!(outputs(&result), [Some("out-w1"), Some("out-w2")]);
        assert_eq!(oks(&result), [false, true]);
        assert_eq!(result.failed_sessions, ["w1"]);
        assert!(result.divergent_sessions.is_empty(), "not compared");
    }
}

#[tokio::test(start_paused = true)]
async fn the_odd_answer_out_is_flagged() {
    for change in [|_: &mut FanOutGroup| {}, sequential] {
        let on_send = answers(&[
            ("w1", "hello world"),
            ("w2", "hello world"),
            ("w3", "completely different text xyz"),
        ]);
        let hub = FakeHub::new(BUS(), &["w1", "w2", "w3"], on_send);
        let rig = Rig::with_group(hub, &["w1", "w2", "w3"], change);
        let result = rig.send("cmd\n").await;
        assert_eq!(result.divergent_sessions, ["w3"]);
        let flags: Vec<_> = result.results.iter().map(|r| r.divergent).collect();
        assert_eq!(flags, [false, false, true]);
    }
}

#[tokio::test(start_paused = true)]
async fn sequential_stops_at_the_first_error() {
    // The pattern is matched case-sensitively, as the reference does.
    for (pattern, contacted) in [("ERROR:", 2), ("error:", 3), ("", 1)] {
        let on_send = answers(&[("w1", "success"), ("w2", "ERROR: something failed")]);
        let hub = FakeHub::new(BUS(), &["w1", "w2", "w3"], on_send);
        let rig = Rig::with_group(hub, &["w1", "w2", "w3"], |group| {
            sequential(group);
            group.stop_on_first_error = true;
            group.error_pattern = Some(pattern.to_owned());
        });
        let result = rig.send("deploy\n").await;
        assert_eq!(rig.hub.sent_to().len(), contacted, "{pattern}");
        assert_eq!(result.failed_sessions.len(), 3 - contacted, "{pattern}");
        assert_eq!(result.results.len(), 3);
    }
}

#[tokio::test(start_paused = true)]
async fn dropping_a_send_unsubscribes() {
    for change in [|_: &mut FanOutGroup| {}, sequential] {
        let hub = FakeHub::new(BUS(), &["w1"], silent());
        let rig = Rig::with_group(hub, &["w1"], |group| {
            change(group);
            group.quiesce_ms = 5000;
        });
        let send = tokio::time::timeout(Duration::from_millis(20), rig.send("id\n"));
        assert!(send.await.is_err());
        assert_eq!(rig.hub.sent_to(), ["w1"]);
        assert_eq!(rig.hub.bus.as_ref().unwrap().subscriber_count("w1"), 0);
    }
}

// -- Collection -------------------------------------------------------------

async fn collect(bus: &EventBus, quiesce_ms: i64, max_ms: i64, events: &[Event]) -> (String, u64) {
    let capture = Capture::open(Some(bus), "w1").unwrap();
    for event in events {
        bus.enqueue("w1", event);
    }
    let collected = capture.collect(quiesce_ms, max_ms).await;
    (collected.output, collected.elapsed_ms)
}

#[tokio::test(start_paused = true)]
async fn terminal_output_wins_over_screens() {
    let bus = EventBus::new(EventBusOptions::default());
    let term = |text| event("term", "data", text);
    let screen = |text| event("snapshot", "screen", text);
    for (events, want) in [
        (vec![term("hello "), term("world")], "hello world"),
        (vec![screen("first"), screen("last"), screen("")], "last"),
        (vec![screen("ignored"), term("captured")], "captured"),
        (vec![term(""), screen(""), term("real")], "real"),
        (vec![event("analysis", "data", "other")], ""),
    ] {
        let (output, elapsed) = collect(&bus, 80, 5000, &events).await;
        assert_eq!(output, want);
        assert!((80..=85).contains(&elapsed), "ends on silence: {elapsed}");
    }
}

#[tokio::test(start_paused = true)]
async fn collection_ends_at_the_cap_on_disconnect_and_without_a_bus() {
    let none = Capture::open(None, "w1").unwrap().collect(100, 1000).await;
    assert_eq!((none.output.as_str(), none.elapsed_ms), ("", 0));

    let bus = EventBus::new(EventBusOptions::default());
    let queued = Capture::open(Some(&bus), "w1").unwrap();
    term(&bus, "w1", "never read");
    let collected = queued.collect(10_000, 0).await;
    assert_eq!((collected.output.as_str(), collected.cut_short), ("", true));

    let capture = Capture::open(Some(&bus), "w1").unwrap();
    term(&bus, "w1", "partial");
    bus.close_worker("w1");
    let start = Instant::now();
    let collected = capture.collect(10_000, 10_000).await;
    assert_eq!(collected.output, "partial");
    assert!(!collected.cut_short);
    assert!(start.elapsed() < Duration::from_secs(1));

    let capture = Capture::open(Some(&bus), "w1").unwrap();
    let talk = async {
        loop {
            term(&bus, "w1", "x");
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    };
    tokio::select! {
        collected = capture.collect(10_000, 120) => {
            assert!((120..=125).contains(&collected.elapsed_ms), "{collected:?}");
            assert!(collected.output.len() >= 40);
        }
        () = talk => {}
    }
}
