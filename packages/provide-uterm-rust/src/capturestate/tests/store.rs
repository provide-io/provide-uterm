// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sessions kept, and the previous ones they leave.

use std::sync::{mpsc, Arc, Mutex, OnceLock};

use serde_json::json;

use super::super::*;
use super::fixture::{fixture, ids, read_json, NOW};
use super::{definition, screen, valid, SID};

const DAY: f64 = 86_400.0;

fn session(user: &str, pid: usize) -> String {
    format!("pam-{user}-capture-{pid}-9")
}

#[test]
fn only_a_pam_capture_session_is_tracked() {
    let mut capture = definition(SID, None);
    assert!(CaptureStateStore::tracks(&capture));
    assert!(!CaptureStateStore::tracks(&definition("my-capture", None)));
    capture.connector_type = "pty".to_owned();
    assert!(!CaptureStateStore::tracks(&capture));
}

#[test]
fn a_kept_session_is_written() {
    let fixture = fixture(true, 7, 2);
    let store = &fixture.store;
    assert_eq!(
        store.track(definition(SID, Some("alice")), "inst-1"),
        "inst-1"
    );
    assert_eq!(
        store.track(definition(SID, Some("bob")), "inst-2"),
        "inst-1"
    );
    store.flush(SID);
    let data = read_json(&fixture.live());
    assert_eq!(data["session"]["owner"], "alice");
    assert_eq!(data["login"], json!({"pid": 4242, "start_ticks": 777}));
    assert_eq!(
        (&data["screen"], &data["scrollback"]),
        (&json!(null), &json!([]))
    );
    assert!(data.get("ended_at").is_none());

    store.set_definition(definition(SID, Some("bob")));
    let rows = ["r1", "r2", "r3"].map(str::to_owned);
    store.save_screen(SID, screen("a\nb"), &rows);
    let data = read_json(&fixture.live());
    assert_eq!(data["session"]["owner"], "bob");
    assert_eq!(
        data["screen"],
        json!({"ansi": "a\nb", "cols": 80, "rows": 24})
    );
    assert_eq!(
        (&data["scrollback"], &data["saved_at"]),
        (&json!(["r2", "r3"]), &json!(NOW))
    );
    assert_eq!(store.scrollback(SID), ["r2", "r3"]);
}

#[test]
fn what_is_not_kept_is_not_written() {
    let off = fixture(false, 7, 10);
    off.store.track(definition(SID, None), "i");
    off.store.save_screen(SID, screen("x"), &[]);
    let untracked = fixture(true, 7, 10);
    untracked.store.set_definition(definition(SID, None));
    untracked.store.save_screen(SID, screen("x"), &[]);
    untracked.store.flush(SID);
    untracked.store.end(SID);
    assert!(!off.state().exists() && !untracked.state().exists());

    let no_previous = fixture(true, 0, 50);
    assert_eq!(no_previous.store.scrollback_lines(), 0);
    no_previous.store.track(definition(SID, None), "i");
    no_previous
        .store
        .save_screen(SID, screen("x"), &["r1".to_owned()]);
    assert_eq!(read_json(&no_previous.live())["scrollback"], json!([]));
    no_previous.store.end(SID);
    assert!(!no_previous.live().exists() && no_previous.ids().is_empty());
}

#[test]
fn the_scrollback_goes_before_the_screen() {
    let fixture = fixture(true, 7, 10);
    fixture.store.track(definition(SID, None), "i");
    let big = vec!["x".repeat(MAX_RECORD_BYTES / 5); 6];
    fixture.store.save_screen(SID, screen("kept"), &big);
    let data = read_json(&fixture.live());
    assert_eq!(
        (&data["screen"]["ansi"], &data["scrollback"]),
        (&json!("kept"), &json!([]))
    );
    fixture
        .store
        .save_screen(SID, screen(&"y".repeat(MAX_RECORD_BYTES)), &[]);
    assert_eq!(read_json(&fixture.live())["screen"]["ansi"], "kept");
}

#[test]
fn a_session_that_ends_becomes_a_previous_one() {
    let fixture = fixture(true, 7, 10);
    let store = &fixture.store;
    fixture.ended(SID, Some("alice"), "last");
    assert!(!fixture.live().exists());
    let data = read_json(&fixture.previous(SID));
    assert_eq!(
        (&data["kind"], &data["ended_at"]),
        (&json!("previous"), &json!(NOW + 1.0))
    );
    let listed = store.previous_sessions().remove(0);
    assert_eq!((listed.screen.as_ref(), listed.scrollback.len()), (None, 0));
    assert_eq!(
        serde_json::to_value(listed.summary()).unwrap(),
        json!({"id": SID, "display_name": "suokki (pts/3) [live]", "owner": "alice",
               "tenant_id": null, "ended_at": NOW + 1.0, "cols": 80, "rows": 24})
    );
    let read = store.previous_session(SID).unwrap();
    assert_eq!(
        (read.screen.as_deref(), read.scrollback),
        (Some("last"), vec!["above".to_owned()])
    );

    assert_eq!(store.previous_session("../live/x"), None);
    std::fs::remove_file(fixture.previous(SID)).unwrap();
    assert_eq!(store.previous_session(SID), None);
    assert!(store.previous_summary(SID).is_some());

    // One that never showed a screen leaves nothing.
    store.track(definition(&session("u", 1), None), "i");
    store.end(&session("u", 1));
    assert_eq!(fixture.ids(), [SID]);
}

#[test]
fn an_owner_keeps_only_the_newest() {
    let fixture = fixture(true, 7, 10);
    for pid in 0..PREVIOUS_PER_OWNER + 2 {
        fixture.ended(&session("u", pid), Some("ann"), "x");
        // PAM's user, not the owner of the same name.
        fixture.ended(&session("ann", pid), None, "x");
    }
    fixture.ended(&session("b", 1), Some("bob"), "x");
    fixture.ended(&session("ben", 1), None, "x");
    let ids = fixture.ids();
    assert_eq!(ids.len(), 2 * PREVIOUS_PER_OWNER + 2);
    assert_eq!(ids[..2], [session("ben", 1), session("b", 1)]);
    for user in ["u", "ann"] {
        for (pid, kept) in [(0, false), (1, false), (2, true)] {
            let id = session(user, pid);
            assert_eq!(
                (ids.contains(&id), fixture.previous(&id).exists()),
                (kept, kept)
            );
        }
    }
}

/// Two people of the same name in two tenants are two people.
#[test]
fn an_owner_is_one_of_a_tenant() {
    let fixture = fixture(true, 7, 10);
    let ended = |tenant: Option<&str>, user: &str, pid| {
        let id = session(user, pid);
        let mut of_tenant = definition(&id, Some("ann"));
        of_tenant.tenant_id = tenant.map(str::to_owned);
        fixture.store.track(of_tenant, "i");
        fixture.store.save_screen(&id, screen("x"), &[]);
        fixture.store.end(&id);
    };
    ended(None, "n", 1);
    ended(Some("b"), "b", 1);
    for pid in 0..=PREVIOUS_PER_OWNER {
        ended(Some("a"), "a", pid);
    }
    let ids = fixture.ids();
    assert_eq!(ids.len(), PREVIOUS_PER_OWNER + 2);
    assert!(ids.contains(&session("n", 1)) && ids.contains(&session("b", 1)));
}

#[test]
fn sessions_that_ended_at_once_are_listed_by_id() {
    let fixture = fixture(true, 7, 10);
    for pid in [2, 1, 3] {
        let id = session("u", pid);
        fixture.store.track(definition(&id, None), "i");
        fixture.store.save_screen(&id, screen("x"), &[]);
        fixture.store.end(&id);
    }
    assert_eq!(fixture.ids(), [1, 2, 3].map(|pid| session("u", pid)));
}

#[test]
fn previous_sessions_go_after_their_days() {
    let fixture = fixture(true, 2, 10);
    let (one, two) = (session("u", 1), session("u", 2));
    fixture.ended(&one, None, "one");
    fixture.advance(DAY);
    fixture.ended(&two, None, "two");
    fixture.advance(DAY - 1.0);
    fixture.store.prune();
    assert_eq!(
        fixture.ids().len(),
        2,
        "exactly two days ago is within them"
    );
    let reader = fixture.reopened(2);
    reader.load_previous();
    assert_eq!(ids(&reader).len(), 2);
    fixture.advance(1.0);
    fixture.store.prune();
    assert_eq!(fixture.ids(), [two.as_str()]);
    assert!(!fixture.previous(&one).exists());
    reader.load_previous();
    assert_eq!(ids(&reader), [two.as_str()]);
    assert_eq!(
        reader.previous_session(&two).unwrap().screen.as_deref(),
        Some("two")
    );
}

#[test]
fn an_adopted_session_is_painted_back_once() {
    let fixture = fixture(true, 7, 10);
    let store = &fixture.store;
    store.adopt(valid());
    assert_eq!(store.track(definition(SID, None), "new"), "kept");
    let back = RestoredScreen {
        screen: "back".to_owned(),
        cols: 90,
        rows: 30,
    };
    for _ in 0..2 {
        assert_eq!(store.pending_restore(SID).as_ref(), Some(&back));
    }
    assert_eq!(store.scrollback(SID), ["s"]);
    store.restore_done(SID);
    assert_eq!(store.pending_restore(SID), None);
    store.adopt(CaptureRecord::new(definition(&session("u", 1), None), "i"));
    assert_eq!(store.pending_restore(&session("u", 1)), None, "no screen");
    assert_eq!(store.pending_restore("nobody"), None);
    assert_eq!(store.scrollback("nobody").len(), 0);
    store.adopt(valid());
    store.end(SID);
    store.track(definition(SID, None), "again");
    assert_eq!(store.pending_restore(SID), None);
}

#[test]
fn a_dead_login_ended_when_it_was_last_saved() {
    let fixture = fixture(true, 2, 10);
    let mut old = valid();
    old.saved_at = NOW - 2.0 * DAY - 1.0;
    fixture.store.adopt(old.clone());
    fixture.store.flush(SID);
    fixture.store.end_record(&old);
    assert!(fixture.ids().is_empty(), "past its days");
    assert!(!fixture.previous(SID).exists() && !fixture.live().exists());
    old.saved_at += 1.0;
    fixture.store.end_record(&old);
    let ended_at = fixture.store.previous_summary(SID).unwrap().ended_at;
    assert_eq!(ended_at, Some(NOW - 2.0 * DAY));
}

/// The writing thread says it is in a write, then waits to be let go.
type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);
static GATE: OnceLock<Mutex<Option<Gate>>> = OnceLock::new();

#[test]
fn a_listing_does_not_wait_for_a_write() {
    let mut fixture = fixture(true, 7, 10);
    fixture.store.track(definition(SID, Some("alice")), "i");
    fixture.store.disk.sync = |_| {
        let gate = GATE.get().unwrap().lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
        Ok(())
    };
    let (entered, writing) = mpsc::channel();
    let (release, released) = mpsc::channel();
    assert!(GATE.set(Mutex::new(Some((entered, released)))).is_ok());
    std::thread::scope(|scope| {
        scope.spawn(|| fixture.store.flush(SID));
        writing.recv().unwrap();
        // Both would hang if the write held the store's lock.
        assert_eq!(fixture.store.previous_sessions().len(), 0);
        fixture.store.set_definition(definition(SID, Some("bob")));
        release.send(()).unwrap();
    });
    assert_eq!(read_json(&fixture.live())["session"]["owner"], "alice");
    fixture.store.flush(SID);
    assert_eq!(read_json(&fixture.live())["session"]["owner"], "bob");
}

#[test]
fn writes_and_ends_of_a_session_from_many_threads() {
    let fixture = fixture(true, 7, 10);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..20 {
                    fixture.store.track(definition(SID, None), "i");
                    fixture.store.save_screen(SID, screen("x"), &[]);
                    fixture.store.end(SID);
                }
            });
        }
    });
    assert!(!fixture.live().exists(), "no write came after the end");
    assert_eq!(fixture.ids(), [SID]);
    assert_eq!(
        Arc::strong_count(&fixture.store.writer(SID)),
        2,
        "the locks are forgotten"
    );
}
