// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Changing the owner and the visibility of a previous session.

use std::fs;
use std::io;

use super::super::*;
use super::fixture::{fixture, ids, read_json};
use super::SID;
use crate::serverconfig::Visibility;

fn owner(name: &str) -> PreviousChanges {
    PreviousChanges {
        owner: Some(name.to_owned()),
        visibility: None,
    }
}

fn session(pid: usize) -> String {
    format!("pam-u-capture-{pid}-9")
}

#[test]
fn a_change_keeps_the_rest() {
    let fixture = fixture(true, 7, 10);
    fixture.ended(SID, Some("alice"), "last screen");
    let mut before = read_json(&fixture.previous(SID));
    let store = &fixture.store;
    let visible = PreviousChanges {
        owner: None,
        visibility: Some(Visibility::Operator),
    };
    let changed = store.update_previous(SID, &visible).unwrap().unwrap();
    assert_eq!(changed.definition.owner.as_deref(), Some("alice"));
    let changed = store.update_previous(SID, &owner("bob")).unwrap().unwrap();
    assert_eq!(changed.definition.visibility, Visibility::Operator);
    assert_eq!(changed.screen, None);
    assert_eq!(store.previous_summary(SID), Some(changed));
    before["session"]["owner"] = "bob".into();
    before["session"]["visibility"] = "operator".into();
    assert_eq!(read_json(&fixture.previous(SID)), before);

    let again = fixture.reopened(7);
    again.load_previous();
    let read = again.previous_session(SID).unwrap();
    assert_eq!(read.definition.owner.as_deref(), Some("bob"));
    assert_eq!(read.screen.as_deref(), Some("last screen"));
}

#[test]
fn a_session_that_cannot_be_read_is_none() {
    let fixture = fixture(true, 7, 10);
    let update = |id: &str| fixture.store.update_previous(id, &owner("bob"));
    assert_eq!(update(SID), Ok(None));
    let path = fixture.previous(SID);
    for garbled in [false, true] {
        fixture.ended(SID, Some("alice"), "x");
        if garbled {
            fs::write(&path, b"{not json").unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        assert_eq!(update(SID), Ok(None));
        assert_eq!(fixture.ids().len(), 0);
        assert_eq!(path.exists(), garbled, "an unreadable file is not removed");
    }
}

#[test]
fn a_failed_write_changes_nothing() {
    let mut fixture = fixture(true, 7, 10);
    fixture.ended(SID, Some("alice"), "x");
    let before = read_json(&fixture.previous(SID));
    let listed = fixture.store.previous_summary(SID);
    fixture.store.disk.rename = |_, _| Err(io::Error::other("disk full"));
    let update = fixture.store.update_previous(SID, &owner("bob"));
    assert_eq!(update, Err(NotSaved));
    assert_eq!(read_json(&fixture.previous(SID)), before);
    assert_eq!(fixture.store.previous_summary(SID), listed);
}

#[test]
fn the_new_owners_cap_applies() {
    // The changed session is the newest, or the oldest and the one to go.
    for newest in [true, false] {
        let fixture = fixture(true, 7, 10);
        if !newest {
            fixture.ended(SID, Some("alice"), "x");
        }
        for pid in 0..PREVIOUS_PER_OWNER {
            fixture.ended(&session(pid), Some("bob"), "x");
        }
        if newest {
            fixture.ended(SID, Some("alice"), "x");
        }
        let updated = fixture.store.update_previous(SID, &owner("bob")).unwrap();
        assert_eq!(updated.is_some(), newest);
        assert_eq!(fixture.previous(SID).exists(), newest);
        assert_eq!(fixture.previous(&session(0)).exists(), !newest);
        assert_eq!(ids(&fixture.store).len(), PREVIOUS_PER_OWNER);
    }
}

#[test]
fn a_change_waits_for_the_sessions_lock() {
    let fixture = fixture(true, 7, 10);
    fixture.ended(SID, Some("alice"), "x");
    let writer = fixture.store.writer(SID);
    std::thread::scope(|scope| {
        let turn = writer.lock().unwrap();
        let update = scope.spawn(|| fixture.store.update_previous(SID, &owner("bob")));
        // The map, this thread and the waiting one.
        while std::sync::Arc::strong_count(&writer) < 3 {
            std::thread::yield_now();
        }
        let listed = fixture.store.previous_summary(SID).unwrap();
        assert_eq!(listed.definition.owner.as_deref(), Some("alice"));
        drop(turn);
        assert!(update.join().unwrap().unwrap().is_some());
    });
}
