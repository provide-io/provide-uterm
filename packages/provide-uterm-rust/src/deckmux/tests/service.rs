// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{json, Value};

use super::obj;
use crate::deckmux::protocol::Message;
use crate::deckmux::{
    identity_as_principal, AnonConn, Broadcaster, Conn, DeckMuxError, DeckMuxPresence, Principal,
    QueueMode, ResolvedIdentity,
};
#[cfg(not(mutation_core))]
use crate::hub::encode_worker_frame;
use crate::people::identity_in;
use crate::pycompat::loads;

#[derive(Default)]
struct Calls {
    sent: Vec<(String, Message)>,
    fail_next: bool,
}

#[derive(Default)]
struct FakeHub(Mutex<Calls>);

impl Broadcaster for FakeHub {
    fn broadcast(&self, worker_id: &str, msg: &Message) -> Result<(), DeckMuxError> {
        let mut calls = self.calls();
        calls.sent.push((worker_id.to_owned(), msg.clone()));
        if std::mem::take(&mut calls.fail_next) {
            return Err(DeckMuxError::Broadcast("boom".into()));
        }
        Ok(())
    }
}

impl FakeHub {
    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn count(&self) -> usize {
        self.calls().sent.len()
    }
    fn last(&self) -> (String, Message) {
        self.0
            .lock()
            .expect("lock")
            .sent
            .last()
            .expect("sent")
            .clone()
    }
    fn reset(&self) {
        self.calls().sent.clear();
    }
    fn fail_next(&self) {
        self.calls().fail_next = true;
    }
}

struct Named(&'static str, Option<&'static str>);

impl Principal for Named {
    fn subject_id(&self) -> &str {
        self.0
    }
    fn person(&self) -> String {
        identity_in(Some("acme"), self.0)
    }
    fn display_name(&self) -> Option<&str> {
        self.1
    }
}

struct SubjectOnly;

impl Principal for SubjectOnly {
    fn subject_id(&self) -> &'static str {
        "svc-456"
    }
    fn person(&self) -> String {
        "/svc-456".to_owned()
    }
}

const ALICE: Named = Named("sre:alice", Some("Alice"));

fn service() -> (DeckMuxPresence, Arc<FakeHub>) {
    let hub = Arc::new(FakeHub::default());
    (DeckMuxPresence::new(hub.clone()), hub)
}

fn connect(d: &DeckMuxPresence, ws: &AnonConn, role: &str) -> Message {
    d.on_browser_connect("w1", ws, role, None).expect("connect")
}

fn send(d: &DeckMuxPresence, ws: &AnonConn, msg: Value) -> Result<(), DeckMuxError> {
    d.handle_message("w1", ws, &obj(msg), None)
}

#[test]
fn connect_sends_sync() {
    let (d, hub) = service();
    let result = connect(&d, &AnonConn::default(), "operator");
    assert_eq!(result["type"], "presence_sync");
    assert_eq!(result["users"][0]["role"], "operator");
    assert_eq!(
        result["config"],
        json!({"auto_transfer_idle_s": 30, "keystroke_queue": "display"})
    );
    assert_eq!(hub.count(), 0);
}

#[test]
fn second_connect_broadcasts_sync_with_distinct_colors() {
    let (d, hub) = service();
    connect(&d, &AnonConn::default(), "admin");
    let result = connect(&d, &AnonConn::default(), "viewer");
    let users = result["users"].as_array().expect("users");
    assert_eq!(users.len(), 2);
    assert_ne!(users[0]["color"], users[1]["color"]);
    assert_eq!(hub.count(), 1);
    assert_eq!(hub.last(), ("w1".to_owned(), result));
}

#[test]
fn connect_principal_variants() {
    let (d, _) = service();
    let user = |worker: &str, p: &dyn Principal| {
        d.on_browser_connect(worker, &AnonConn::default(), "admin", Some(p))
            .expect("connect")["users"][0]
            .clone()
    };
    let u = user("w1", &Named("user-123", Some("Alice Smith")));
    assert_eq!(
        (&u["name"], &u["user_id"], &u["initials"]),
        (&json!("Alice Smith"), &json!("acme/user-123"), &json!("AS"))
    );
    let u = user("w2", &SubjectOnly);
    assert_eq!(
        (&u["name"], &u["user_id"]),
        (&json!("svc-456"), &json!("/svc-456"))
    );
    assert_eq!(
        user("w3", &Named("sre:carol", Some("")))["name"],
        "sre:carol"
    );
    let principal = identity_as_principal(ResolvedIdentity {
        subject: "sre:alice".into(),
        claims: obj(json!({"display_name": "Alice Smith"})),
        fingerprint: "SHA256:abc".into(),
    });
    let u = user("w4", &principal);
    assert_eq!(
        (&u["user_id"], &u["name"], &u["initials"], &u["role"]),
        (
            &json!("/sre:alice"),
            &json!("Alice Smith"),
            &json!("AS"),
            &json!("admin")
        )
    );
}

#[test]
fn connect_anonymous() {
    let (d, _) = service();
    let ws = AnonConn::default();
    let u = connect(&d, &ws, "viewer")["users"][0].clone();
    assert_eq!(u["user_id"], ws.deckmux_anon_id());
    assert_eq!(u["initials"].as_str().expect("initials").len(), 2);
}

#[test]
fn connect_broadcast_error() {
    let (d, hub) = service();
    connect(&d, &AnonConn::default(), "viewer");
    hub.fail_next();
    assert!(d
        .on_browser_connect("w1", &AnonConn::default(), "operator", None)
        .is_err());
}

#[test]
fn disconnect() {
    let (d, hub) = service();
    let ws = AnonConn::default();
    d.on_browser_disconnect("w1", &ws).expect("absent");
    assert_eq!(hub.count(), 0);

    connect(&d, &ws, "admin");
    d.on_browser_disconnect("w1", &ws).expect("leave");
    assert_eq!(
        Value::Object(hub.last().1),
        json!({"type": "presence_leave", "user_id": ws.deckmux_anon_id()})
    );

    connect(&d, &ws, "admin");
    hub.fail_next();
    assert!(d.on_browser_disconnect("w1", &ws).is_err());
}

#[test]
fn disconnect_authenticated_and_ghost() {
    let (d, hub) = service();
    let ws = AnonConn::default();
    d.on_browser_connect("w1", &ws, "operator", Some(&ALICE))
        .expect("connect");
    d.on_browser_disconnect("w1", &AnonConn::default())
        .expect("ghost");
    assert_eq!(hub.count(), 0);
    d.on_browser_disconnect("w1", &ws).expect("leave");
    assert_eq!(hub.last().1["user_id"], "acme/sre:alice");
}

#[test]
fn presence_update_broadcasts_all_cursor_fields() {
    let (d, hub) = service();
    let ws = AnonConn::default();
    d.on_browser_connect("w1", &ws, "operator", Some(&ALICE))
        .expect("connect");
    let fields = json!({
        "scroll_line": 4, "scroll_range": [4, 22], "total_lines": 9, "typing": true,
        "cols": 132, "rows": 43, "pin": {"row": 2, "col": 3},
    });
    let mut msg = obj(fields.clone());
    msg.insert("type".into(), "presence_update".into());
    d.handle_message("w1", &ws, &msg, Some(&ALICE)).expect("ok");
    let sent = hub.last().1;
    assert_eq!(sent["type"], "presence_update");
    assert_eq!(sent["user_id"], "acme/sre:alice");
    for (key, value) in obj(fields) {
        assert_eq!(sent[&key], value, "{key}");
    }
    let stored = d
        .get_presence_store("w1")
        .get("acme/sre:alice")
        .expect("alice");
    assert_eq!(stored.total_lines, json!(9));
}

#[test]
fn presence_update_dropped() {
    let (d, hub) = service();
    let ws = AnonConn::default();
    send(
        &d,
        &ws,
        json!({"type": "presence_update", "scroll_line": 1}),
    )
    .expect("unknown user");
    assert_eq!(hub.count(), 0);
    connect(&d, &ws, "operator");
    let big: serde_json::Map<String, Value> =
        (0..17).map(|i| (format!("k{i}"), json!(i))).collect();
    send(
        &d,
        &ws,
        json!({"type": "presence_update", "selection": big}),
    )
    .expect("dropped");
    assert_eq!(hub.count(), 0);
    let stored = d.get_presence_store("w1").get(&ws.deckmux_anon_id());
    assert!(stored.expect("user").selection.is_none());
    hub.fail_next();
    assert!(send(
        &d,
        &ws,
        json!({"type": "presence_update", "scroll_line": 1})
    )
    .is_err());
}

#[test]
fn only_owner_typing_resets_warning() {
    let (d, _) = service();
    let ws = AnonConn::default();
    connect(&d, &ws, "admin");
    let manager = d.get_transfer_manager("w1", None);
    let typing = json!({"type": "presence_update", "typing": true});
    manager.latch_warning();
    send(&d, &ws, typing.clone()).expect("ok");
    assert!(manager.warning_sent());
    d.get_presence_store("w1").set_owner(&ws.deckmux_anon_id());
    send(&d, &ws, typing).expect("ok");
    assert!(!manager.warning_sent());
}

#[test]
fn queued_input() {
    let (d, hub) = service();
    let (a, b) = (AnonConn::default(), AnonConn::default());
    send(&d, &a, json!({"type": "queued_input", "keys": "x"})).expect("unknown user");
    assert_eq!(hub.count(), 0);
    let ws = AnonConn::default();
    connect(&d, &ws, "viewer");
    send(&d, &ws, json!({"type": "queued_input"})).expect("ok");
    assert_eq!(hub.last().1["queued_keys"], "");
    connect(&d, &b, "viewer");
    send(&d, &ws, json!({"type": "queued_input", "keys": "abc"})).expect("ok");
    send(&d, &b, json!({"type": "queued_input", "keys": "xyz"})).expect("ok");
    assert_eq!(hub.last().1["type"], "presence_update");
    assert_eq!(hub.last().1["queued_keys"], "xyz");
    hub.fail_next();
    assert!(send(&d, &b, json!({"type": "queued_input", "keys": "a"})).is_err());
}

/// What is no text is no keystroke: it is dropped, and nothing said of it.
#[test]
fn queued_input_that_is_no_text_golden() {
    let golden = read_golden();
    let rows = golden["queue"]["broadcast_on_no_text"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    let (d, hub) = service();
    let ws = AnonConn::default();
    connect(&d, &ws, "viewer");
    for keys in ["ls", "\u{1b}[A"] {
        send(&d, &ws, json!({"type": "queued_input", "keys": keys})).expect("ok");
    }
    let told = hub.count();
    for row in rows {
        send(
            &d,
            &ws,
            json!({"type": "queued_input", "keys": row["keys"]}),
        )
        .expect("ok");
        assert_eq!(hub.count(), told, "{row}");
    }
    send(&d, &ws, json!({"type": "queued_input", "keys": "!"})).expect("ok");
    let after = &golden["queue"]["broadcast_after_no_text"][0]["msg"];
    assert_eq!(hub.last().1["queued_keys"], after["queued_keys"]);
}

#[test]
fn control_request_grant_ignore_release() {
    let (d, hub) = service();
    let (a, b) = (AnonConn::default(), AnonConn::default());
    connect(&d, &a, "admin");
    connect(&d, &b, "admin");
    let request = json!({"type": "control_request"});
    let id = a.deckmux_anon_id();

    hub.reset();
    send(&d, &a, request.clone()).expect("grant");
    let sent = hub.last().1;
    assert_eq!(sent["type"], "control_transfer");
    assert_eq!(sent["from_user_id"], "");
    assert_eq!(sent["to_user_id"], id);
    assert_eq!(sent["reason"], "handover");
    let store = d.get_presence_store("w1");
    assert_eq!(store.get_owner().map(|p| p.user_id), Some(id.clone()));

    hub.reset();
    send(&d, &b, request.clone()).expect("ignored");
    assert_eq!(hub.count(), 0);
    assert_eq!(store.get_owner().map(|p| p.user_id), Some(id.clone()));

    send(&d, &a, request.clone()).expect("release");
    let sent = hub.last().1;
    assert_eq!(sent["from_user_id"], id);
    assert_eq!(sent["to_user_id"], "");
    assert_eq!(store.get_owner(), None);

    hub.fail_next();
    assert!(send(&d, &a, request.clone()).is_err(), "grant error");
    hub.fail_next();
    assert!(send(&d, &a, request).is_err(), "release error");
}

#[test]
fn an_unknown_message_is_ignored() {
    let (d, hub) = service();
    let ws = AnonConn::default();
    connect(&d, &ws, "operator");
    send(&d, &ws, json!({"type": "unknown_msg"})).expect("ignored");
    assert_eq!(hub.count(), 0);
}

#[test]
fn managers_and_stores_are_memoized() {
    let (d, _) = service();
    let config = obj(json!({"auto_transfer_idle_s": 45.0, "keystroke_queue": "replay"}));
    let manager = d.get_transfer_manager("w1", Some(&config));
    assert_eq!(
        (manager.auto_idle_s(), manager.queue_mode()),
        (45.0, QueueMode::Replay)
    );
    assert!(Arc::ptr_eq(&manager, &d.get_transfer_manager("w1", None)));
    let default = d.get_transfer_manager("w2", Some(&obj(json!({}))));
    assert_eq!(
        (default.auto_idle_s(), default.queue_mode()),
        (30.0, QueueMode::Display)
    );
    assert!(Arc::ptr_eq(
        &d.get_presence_store("w1"),
        &d.get_presence_store("w1")
    ));
}

#[test]
fn anon_ids_are_stable_and_distinct() {
    let a = AnonConn::default();
    let id = a.deckmux_anon_id();
    assert_eq!(id, a.deckmux_anon_id());
    assert_eq!(id.len(), 32);
    assert_ne!(id, AnonConn::default().deckmux_anon_id());
}

#[test]
fn concurrent_service() {
    let (d, _) = service();
    std::thread::scope(|scope| {
        for g in 0..6 {
            let d = &d;
            scope.spawn(move || {
                let worker = format!("w{}", g % 3);
                let ws = AnonConn::default();
                d.on_browser_connect(&worker, &ws, "operator", None)
                    .expect("connect");
                for i in 0..100 {
                    for msg in [
                        json!({"type": "presence_update", "scroll_line": i}),
                        json!({"type": "queued_input", "keys": "ls\r"}),
                        json!({"type": "control_request"}),
                    ] {
                        d.handle_message(&worker, &ws, &obj(msg), None).expect("ok");
                    }
                }
                d.on_browser_disconnect(&worker, &ws).expect("leave");
            });
        }
    });
}

fn read_golden() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/deckmux_service_golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn updates(section: &str, want: usize) -> Vec<Value> {
    let golden = read_golden();
    let rows = golden[section].as_array().unwrap().clone();
    assert_eq!(rows.len(), want, "{section}");
    rows
}

/// What an owner's `raw` update has the hub broadcast, and whether it cleared
/// the idle warning.
fn update(raw: &str) -> (Vec<Message>, bool) {
    let hub = Arc::new(FakeHub::default());
    let service = DeckMuxPresence::new(Arc::clone(&hub) as Arc<dyn Broadcaster>);
    let (ws, alice) = (AnonConn::default(), Named("u1", Some("Alice")));
    service
        .on_browser_connect("w1", &ws, "operator", Some(&alice))
        .unwrap();
    service.get_presence_store("w1").set_owner("u1");
    let manager = service.get_transfer_manager("w1", None);
    let warn = || manager.check_auto_transfer(25.0, &["u2".to_owned()]).0;
    assert!(warn());
    hub.reset();
    let message = obj(loads(raw).unwrap());
    service
        .handle_message("w1", &ws, &message, Some(&alice))
        .unwrap();
    let sent = std::mem::take(&mut hub.calls().sent);
    (sent.into_iter().map(|(_, msg)| msg).collect(), warn())
}

#[test]
fn update_wire_golden() {
    for row in updates("update_wire", 26) {
        let raw = row["raw"].as_str().unwrap();
        let (sent, reset) = update(raw);
        let sent: Vec<Value> = sent
            .into_iter()
            .map(|msg| json!({"worker_id": "w1", "msg": msg}))
            .collect();
        assert_eq!(json!(sent), row["broadcast"], "{raw}");
        assert_eq!(reset, row["warning_reset"], "{raw}");
    }
}

#[cfg(not(mutation_core))]
#[test]
fn update_numbers_golden() {
    for row in updates("update_numbers", 25) {
        let raw = row["raw"].as_str().unwrap();
        let (sent, reset) = update(raw);
        let sent: Vec<String> = sent.iter().map(encode_worker_frame).collect();
        assert_eq!(json!(sent), row["sent"], "{raw}");
        assert_eq!(reset, row["warning_reset"], "{raw}");
    }
}

#[test]
fn a_principal_need_not_have_a_name() {
    assert_eq!(SubjectOnly.display_name(), None);
}

/// A connection whose id the corpus chose.
struct Numbered(u8);

impl Conn for Numbered {
    fn deckmux_anon_id(&self) -> String {
        format!("{:032}", self.0)
    }
}

/// What the hub was asked to broadcast since the last call, as recorded.
fn wire(hub: &FakeHub) -> Value {
    let sent = std::mem::take(&mut hub.calls().sent);
    let sent = sent.into_iter();
    sent.map(|(worker_id, msg)| json!({"worker_id": worker_id, "msg": msg}))
        .collect()
}

fn users(d: &DeckMuxPresence) -> Value {
    let users = d.get_presence_store("w1").get_all();
    users.into_iter().map(|user| user.user_id).collect()
}

#[test]
fn who_only_watches_stays_on_the_list() {
    let (d, _) = service();
    let watcher = Numbered(1);
    let join = |ws| d.on_browser_connect("w1", ws, "viewer", None).unwrap();
    join(&watcher);
    let store = d.get_presence_store("w1");
    store.backdate(&watcher.deckmux_anon_id(), 3600.0);
    assert_eq!(
        json!(join(&Numbered(2))),
        read_golden()["idle"]["joiner_sync"]
    );
}

#[test]
fn a_second_tab_takes_nothing_and_only_the_last_one_leaves() {
    let golden = &read_golden()["tabs"];
    let (d, hub) = service();
    let (other, first, second) = (Numbered(1), Numbered(2), Numbered(3));
    let join = |ws: &Numbered, role, who: Option<&dyn Principal>| {
        d.on_browser_connect("w1", ws, role, who).unwrap()
    };
    join(&other, "viewer", None);
    join(&first, "viewer", Some(&ALICE));
    for msg in [
        json!({"type": "control_request"}),
        json!({"type": "presence_update", "scroll_line": 7}),
    ] {
        d.handle_message("w1", &first, &obj(msg), Some(&ALICE))
            .unwrap();
    }
    hub.reset();
    let sync = join(&second, "operator", Some(&ALICE));
    assert_eq!(json!(sync), golden["second_sync"]);
    assert_eq!(wire(&hub), golden["broadcast_after_second"]);
    for (name, tab) in [
        ("never_joined", &Numbered(4)),
        ("first", &first),
        ("first_again", &first),
        ("second", &second),
    ] {
        d.on_browser_disconnect("w1", tab).unwrap();
        let closed = json!({"broadcast": wire(&hub), "users": users(&d)});
        assert_eq!(closed, golden["closed"][name], "{name}");
    }
}

#[test]
fn nothing_is_kept_once_nobody_is_left() {
    let golden = &read_golden()["last_one_out"];
    let (d, hub) = service();
    let (first, again) = (Numbered(1), Numbered(2));
    let say = |ws: &Numbered, msg: Value| {
        d.handle_message("w1", ws, &obj(msg), Some(&ALICE)).unwrap();
    };
    d.on_browser_connect("w1", &first, "viewer", Some(&ALICE))
        .unwrap();
    say(&first, json!({"type": "queued_input", "keys": "ls"}));
    assert_eq!(d.has_state("w1"), (true, true));
    hub.reset();
    d.on_browser_disconnect("w1", &first).unwrap();
    assert_eq!(wire(&hub), golden["broadcast_on_leave"]);
    assert_eq!(golden["kept"], json!([]));
    assert_eq!(d.has_state("w1"), (false, false));
    let sync = d
        .on_browser_connect("w1", &again, "viewer", Some(&ALICE))
        .unwrap();
    assert_eq!(json!(sync), golden["sync_again"]);
    say(&again, json!({"type": "control_request"}));
    assert_eq!(wire(&hub), golden["broadcast_on_grant"]);
}

struct Namesake(Option<&'static str>, &'static str);

impl Principal for Namesake {
    fn subject_id(&self) -> &str {
        self.1
    }
    fn person(&self) -> String {
        identity_in(self.0, self.1)
    }
}

/// People of one name who are of two tenants, or of none, are not each other.
#[test]
fn namesakes_are_told_apart() {
    let golden = &read_golden()["namesakes"];
    let (d, hub) = service();
    let people = [
        Namesake(Some("acme"), "alice"),
        Namesake(Some("globex"), "alice"),
        Namesake(None, "alice"),
        Namesake(None, "acme/alice"),
    ];
    let tabs = [Numbered(1), Numbered(2), Numbered(3), Numbered(4)];
    let mut last = None;
    for (tab, person) in tabs.iter().zip(&people) {
        last = Some(d.on_browser_connect("w1", tab, "viewer", Some(person)));
    }
    assert_eq!(json!(last.unwrap().unwrap()), golden["last_sync"]);
    hub.reset();
    let steps = [
        ("asks", 0, json!({"type": "control_request"})),
        ("a_namesake_asks", 1, json!({"type": "control_request"})),
        (
            "one_without_a_tenant_asks",
            2,
            json!({"type": "control_request"}),
        ),
        (
            "a_namesake_moves",
            1,
            json!({"type": "presence_update", "scroll_line": 7}),
        ),
        ("types", 2, json!({"type": "queued_input", "keys": "ls"})),
        ("gives_it_back", 0, json!({"type": "control_request"})),
    ];
    assert_eq!(golden["steps"].as_object().unwrap().len(), steps.len());
    for (name, index, message) in steps {
        let person = Some(&people[index] as &dyn Principal);
        d.handle_message("w1", &tabs[index], &obj(message), person)
            .unwrap();
        assert_eq!(wire(&hub), golden["steps"][name], "{name}");
    }
    d.on_browser_disconnect("w1", &tabs[2]).unwrap();
    assert_eq!(wire(&hub), golden["broadcast_on_leave"]);
}
