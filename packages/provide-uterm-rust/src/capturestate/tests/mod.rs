// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Shared pieces of the module's tests, and the tests of the record.

use std::path::Path;
use std::sync::Arc;

use proptest::prelude::*;
use serde_json::{json, Value};
use tempfile::TempDir;

use super::*;
use crate::hub::ManualClock;
use crate::serverconfig::{ConfigValue, ConnectorTypes, SessionDefinition};

#[cfg(unix)]
mod files;
#[cfg(unix)]
mod store;
#[cfg(unix)]
mod update;

const SID: &str = "pam-suokki-capture-4242-777";
const NOW: f64 = 1_000_000.0;

fn definition(id: &str, owner: Option<&str>) -> SessionDefinition {
    let value = json!({
        "session_id": id, "display_name": "suokki (pts/3) [live]", "connector_type": "pty_capture",
        "connector_config": {"socket_path": "/run/uterm-capture/s.sock"}, "input_mode": "hijack",
        "tags": ["pam"], "owner": owner, "visibility": "private",
        "created_at": "2026-10-19T12:00:00Z",
    });
    SessionDefinition::from_value(&ConfigValue::from(&value), &ConnectorTypes::default()).unwrap()
}

/// A store in a directory that is not there yet.
struct Fixture {
    store: CaptureStateStore,
    clock: Arc<ManualClock>,
    dir: TempDir,
}

fn fixture(persist: bool, keep_days: u32, lines: usize) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(NOW));
    let state = dir.path().join("state");
    let store = CaptureStateStore::new(state, persist, keep_days, lines, clock.clone());
    Fixture { store, clock, dir }
}

fn screen(text: &str) -> RestoredScreen {
    RestoredScreen {
        screen: text.to_owned(),
        cols: 80,
        rows: 24,
    }
}

impl Fixture {
    fn state(&self) -> std::path::PathBuf {
        self.dir.path().join("state")
    }

    /// Another store over the same files.
    fn reopened(&self, keep_days: u32) -> CaptureStateStore {
        CaptureStateStore::new(self.state(), true, keep_days, 10, self.clock.clone())
    }

    fn advance(&self, seconds: f64) {
        use crate::hub::Clock as _;
        self.clock.set_wall(self.clock.wall() + seconds);
    }

    /// A session that showed `text` and ended a second later.
    fn ended(&self, id: &str, owner: Option<&str>, text: &str) {
        self.store.track(definition(id, owner), "i");
        let above = ["above".to_owned()];
        self.store.save_screen(id, screen(text), &above);
        self.advance(1.0);
        self.store.end(id);
    }

    fn live(&self) -> std::path::PathBuf {
        self.store.path(RecordKind::Live, SID)
    }

    fn previous(&self, id: &str) -> std::path::PathBuf {
        self.store.path(RecordKind::Previous, id)
    }

    fn ids(&self) -> Vec<String> {
        ids(&self.store)
    }
}

fn ids(store: &CaptureStateStore) -> Vec<String> {
    let listed = store.previous_sessions().into_iter();
    listed.map(|one| one.definition.session_id).collect()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn valid() -> CaptureRecord {
    let mut record = CaptureRecord::new(definition(SID, Some("alice")), "kept");
    record.screen = Some("back".to_owned());
    (record.cols, record.rows) = (90, 30);
    record.scrollback = vec!["s".to_owned()];
    record
}

fn valid_json() -> Value {
    serde_json::from_slice(&valid().encode().unwrap()).unwrap()
}

fn parse(data: &Value) -> Result<CaptureRecord, RecordError> {
    CaptureRecord::parse(data.to_string().as_bytes(), SID, RecordKind::Live)
}

#[test]
fn only_a_pam_capture_id_names_a_login() {
    for (id, pid, start_ticks, user) in [
        (SID, 4242, 777, "suokki"),
        ("pam-a-b-capture-1-2", 1, 2, "a-b"),
        ("pam-x-capture-1-2-capture-3-4", 3, 4, "x-capture-1-2"),
    ] {
        let identity = LoginIdentity { pid, start_ticks };
        assert_eq!(login_identity(id), Some(identity));
        assert_eq!(pam_user(id), Some(user));
    }
    let long = format!("pam-{}-capture-1-2", "u".repeat(190));
    for id in [
        "pam-suokki-capture-4242-r1a2b3c4",
        "pam-suokki-pts-3",
        "pam--capture-1-2",
        "xpam-suokki-capture-1-2",
        "pam-suokki-capture-1-2-",
        "pam-suokki-capture-1-2\n",
        "pam-../x-capture-1-2",
        "provide-shell",
        "pam-u-capture-99999999999999999999-1",
        "pam-u-capture-1-99999999999999999999",
        "pam-s\u{fc}-capture-1-2",
        "pam-u-capture-\u{661}-2",
        "pam-a.b-capture-1-2",
        &long,
    ] {
        assert_eq!(login_identity(id), None, "{id}");
    }
    assert_eq!(pam_user("provide-shell"), None);
}

#[test]
fn a_record_that_could_not_be_read_is_not_written() {
    let refused = |change: fn(&mut CaptureRecord)| {
        let mut record = valid();
        change(&mut record);
        record.encode().unwrap_err().to_string()
    };
    let other = refused(|r| r.definition.session_id = "my-capture".to_owned());
    assert_eq!(other, "not a PAM capture session: my-capture");
    assert_eq!(refused(|r| r.cols = 0), "bad screen");
    assert_eq!(refused(|r| r.rows = u32::MAX), "bad screen");
    assert_eq!(refused(|r| r.saved_at = f64::NAN), "bad saved_at");
    assert_eq!(refused(|r| r.ended_at = Some(-1.0)), "bad ended_at");
}

#[test]
fn a_missing_creation_time_is_now() {
    let before = jiff::Timestamp::now();
    let mut data = valid_json();
    let session = data["session"].as_object_mut().unwrap();
    session.shift_remove("created_at");
    assert!(parse(&data).unwrap().definition.created_at >= before);
}

#[test]
fn creation_times() {
    for (time, good) in [
        ("2026-10-19T12:00:00.123456789+05:30", true),
        ("2026-10-19T12:00:00-23:59", true),
        ("2026-10-19T12:00:00", false),
        ("2026-10-19t12:00:00z", false),
        ("2026-10-19T12:00:60Z", false),
        ("2026-10-19T24:00:00Z", false),
        ("2026-10-19T12:00:00+24:00", false),
        ("2026-13-19T12:00:00Z", false),
        ("1760875200", false),
    ] {
        let mut data = valid_json();
        data["session"]["created_at"] = json!(time);
        assert_eq!(parse(&data).is_ok(), good, "{time}");
    }
}

#[test]
fn a_negative_idle_time_is_refused_by_name() {
    let mut data = valid_json();
    data["session"]["auto_transfer_idle_s"] = json!(-1);
    let error = parse(&data).unwrap_err().to_string();
    assert_eq!(error, "bad session: auto_transfer_idle_s");
}

#[test]
fn debug_does_not_show_the_screen() {
    let mut record = valid();
    record.screen = Some("hunter2".to_owned());
    record.scrollback = vec!["hunter2".to_owned()];
    assert!(!format!("{record:?}{:?}", screen("hunter2")).contains("hunter2"));
}

#[test]
fn a_record_without_a_screen() {
    let record = CaptureRecord::new(definition(SID, None), "i");
    let content = record.encode().unwrap();
    let read = CaptureRecord::parse(&content, SID, RecordKind::Live).unwrap();
    assert_eq!(read, record);
    assert_eq!((read.screen, read.cols, read.rows), (None, 0, 0));
}

proptest! {
    #[test]
    fn a_record_reads_back_as_it_was(
        ansi in prop::option::of(any::<String>()),
        cols in 1..=0x7fff_ffff_u32,
        scrollback in prop::collection::vec(any::<String>(), 0..4),
        owner in prop::option::of(any::<String>()),
        saved_at in 0.0..1e12_f64,
        ended_at in prop::option::of(0.0..1e12_f64),
    ) {
        let mut record = CaptureRecord::new(definition(SID, owner.as_deref()), "i");
        if ansi.is_some() {
            (record.cols, record.rows) = (cols, 24);
        }
        record.screen = ansi;
        record.scrollback = scrollback;
        record.saved_at = saved_at;
        record.ended_at = ended_at;
        let kind = if ended_at.is_some() { RecordKind::Previous } else { RecordKind::Live };
        let content = record.encode().unwrap();
        prop_assert_eq!(CaptureRecord::parse(&content, SID, kind), Ok(record));
        let other = if ended_at.is_some() { RecordKind::Live } else { RecordKind::Previous };
        prop_assert!(CaptureRecord::parse(&content, SID, other).is_err());
    }

    /// Any part of the file replaced by anything is read or refused, and what
    /// is read can be written.
    #[test]
    fn anything_in_the_file_is_read_or_refused(
        key in prop::sample::select(vec![
            "format", "kind", "session", "recording_instance", "login", "screen", "scrollback",
            "saved_at", "ended_at", "/display_name", "/connector_config", "/tags", "/created_at",
            "/owner", "/auto_transfer_idle_s", "/recording_enabled",
        ]),
        value in crate::pycompat::strategies::json(),
    ) {
        let mut data = valid_json();
        match key.strip_prefix('/') {
            Some(key) => data["session"][key] = value,
            None => data[key] = value,
        }
        if let Ok(record) = parse(&data) {
            prop_assert!(record.encode().is_ok());
        }
    }

    #[test]
    fn any_bytes_are_refused(content in prop::collection::vec(any::<u8>(), 0..64)) {
        prop_assert!(CaptureRecord::parse(&content, SID, RecordKind::Live).is_err());
    }
}
