// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is read from the disk, and what is refused there.

use std::fs;
use std::io;
use std::os::unix::fs::{symlink, PermissionsExt as _};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::super::files::{errno_name, Disk};
use super::super::*;
use super::fixture::{fixture, Fixture};
use super::{definition, screen, valid, valid_json, SID};
use crate::serverconfig::SessionPersistenceConfig;

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn mode(path: &Path) -> u32 {
    path.metadata().unwrap().permissions().mode() & 0o7777
}

/// Makes the directory of the live files as the store does, and puts a file
/// in it.
fn put(fixture: &Fixture, name: &str, content: &[u8]) -> std::path::PathBuf {
    let live = fixture.state().join("live");
    for directory in [fixture.state(), live.clone()] {
        let _ = fs::create_dir(&directory);
        chmod(&directory, 0o700);
    }
    let path = live.join(name);
    fs::write(&path, content).unwrap();
    path
}

fn file_name() -> String {
    format!("{SID}.json")
}

fn someone_else() -> Option<u32> {
    let user = Disk::default().user;
    user().map(|id| id + 1)
}

fn eio() -> io::Error {
    io::Error::from_raw_os_error(libc::EIO)
}

/// Why the one live file is refused.
fn refusal(fixture: &Fixture) -> String {
    assert_eq!(fixture.store.load_live().len(), 0);
    let error = fixture.store.disk.read_file(&fixture.live()).unwrap_err();
    error.to_string()
}

#[test]
fn live_records_are_read_back() {
    let fixture = fixture(true, 7, 10);
    assert!(fixture.store.load_live().is_empty(), "no directory");
    let content = valid().encode().unwrap();
    let other = put(&fixture, "notes.txt", b"x");
    let hidden = put(&fixture, ".json", &content);
    let half = put(&fixture, ".tmp-abc", b"half");
    put(&fixture, &file_name(), &content);
    assert_eq!(fixture.store.load_live(), [valid()]);
    assert_eq!(
        (other.exists(), hidden.exists(), half.exists()),
        (true, true, false)
    );
}

#[test]
fn a_newer_builds_keys_are_skipped() {
    let mut data = valid_json();
    data["session"]["surprise"] = json!({"nested": 1});
    data["session"]["another"] = json!(2);
    let fixture = fixture(true, 7, 10);
    put(&fixture, &file_name(), data.to_string().as_bytes());
    let read = fixture.store.load_live().remove(0);
    assert_eq!(read.ignored_keys, ["another", "surprise"]);
    assert_eq!(read.definition, valid().definition);
}

#[test]
fn a_file_that_is_not_a_record_costs_only_itself() {
    let content = valid().encode().unwrap();
    let fixture = fixture(true, 7, 10);
    put(&fixture, "pam-a-capture-1-2.json", &content);
    put(&fixture, "pam-b-capture-1-2.json", b"{not json");
    put(&fixture, "pam-c-capture-1-2.json", b"\xc3\x28");
    put(&fixture, &file_name(), &content);
    assert_eq!(fixture.store.load_live().len(), 1);
}

#[test]
fn files_that_are_not_ours_are_refused() {
    let content = valid().encode().unwrap();
    let mut fixture = fixture(true, 7, 10);
    let path = put(&fixture, &file_name(), &vec![b' '; MAX_RECORD_BYTES + 1]);
    assert_eq!(refusal(&fixture), "too large");
    fs::remove_file(&path).unwrap();
    assert_eq!(refusal(&fixture), "cannot open: ENOENT");
    let target = fixture.dir.path().join("elsewhere.json");
    fs::write(&target, &content).unwrap();
    symlink(&target, &path).unwrap();
    assert_eq!(refusal(&fixture), "cannot open: ELOOP");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(refusal(&fixture), "not a regular file");
    fs::remove_dir(&path).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    assert_eq!(refusal(&fixture), "not a regular file", "without a writer");
    fs::remove_file(&path).unwrap();

    put(&fixture, &file_name(), &content);
    fixture.store.disk.read = |_, _| Err(eio());
    assert_eq!(refusal(&fixture), "cannot read: EIO");
    fixture.store.disk.read = |_, content| {
        content.resize(MAX_RECORD_BYTES + 1, b' ');
        Ok(())
    };
    assert_eq!(refusal(&fixture), "too large", "one that grew");
    fixture.store.disk = Disk {
        user: someone_else,
        ..Disk::default()
    };
    let error = fixture.store.disk.read_file(&path).unwrap_err();
    assert_eq!(error.to_string(), "owned by another user");
    fixture.store.disk.user = || None;
    assert!(
        fixture.store.disk.read_file(&path).is_err(),
        "a user nobody knows"
    );
}

#[test]
fn directories_that_are_not_ours_are_skipped() {
    let mut fixture = fixture(true, 7, 10);
    put(&fixture, &file_name(), &valid().encode().unwrap());
    let live = fixture.state().join("live");
    let refusal = |fixture: &Fixture| {
        assert_eq!(fixture.store.load_live().len(), 0);
        fixture
            .store
            .list(RecordKind::Live)
            .unwrap_err()
            .to_string()
    };
    for (wrong, why) in [
        (0o755, "mode 0755, not 0700"),
        (0o300, "mode 0300, not 0700"),
        (0o1700, "mode 1700, not 0700"),
    ] {
        chmod(&live, wrong);
        assert_eq!(refusal(&fixture), why);
    }
    chmod(&live, 0o700);
    fixture.store.disk.user = someone_else;
    let not_ours = "not a directory this user owns";
    assert_eq!(refusal(&fixture), not_ours);
    fixture.store.disk = Disk::default();
    let moved = fixture.state().join("moved");
    fs::rename(&live, &moved).unwrap();
    symlink(&moved, &live).unwrap();
    assert_eq!(refusal(&fixture), not_ours);
    fs::remove_file(&live).unwrap();
    fs::write(&live, b"").unwrap();
    assert_eq!(refusal(&fixture), not_ours);
}

#[test]
fn nothing_is_written_into_a_directory_others_may_use() {
    let mut fixture = fixture(true, 7, 10);
    fixture.store.track(definition(SID, None), "i");
    put(&fixture, "x", b"");
    for directory in [fixture.state().join("live"), fixture.state()] {
        chmod(&directory, 0o755);
        fixture.store.flush(SID);
        assert!(!fixture.live().exists());
        chmod(&directory, 0o700);
    }
    fixture.store.disk.user = someone_else;
    fixture.store.flush(SID);
    assert!(!fixture.live().exists());
    fixture.store.disk = Disk::default();
    fixture.store.flush(SID);
    assert!(fixture.live().exists());

    let parent = fixture.dir.path().join("a");
    let store = CaptureStateStore::new(parent.join("b"), true, 0, 0, fixture.clock.clone());
    store.track(definition(SID, None), "i");
    store.flush(SID);
    assert!(!parent.exists(), "a missing parent is not made");
}

#[test]
fn a_failed_write_leaves_the_old_file() {
    let mut fixture = fixture(true, 7, 10);
    fixture.store.track(definition(SID, None), "i");
    fixture.store.save_screen(SID, screen("old"), &[]);
    let before = fs::read(fixture.live()).unwrap();
    let full: fn() -> io::Error = || io::Error::other("disk full");
    assert_eq!(errno_name(&full()), "disk full");
    let broken = [
        Disk {
            rename: |_, _| Err(eio()),
            ..Disk::default()
        },
        Disk {
            sync: |_| Err(eio()),
            ..Disk::default()
        },
    ];
    for disk in broken {
        fixture.store.disk = disk;
        fixture.store.save_screen(SID, screen("new"), &[]);
        assert_eq!(fs::read(fixture.live()).unwrap(), before);
        let files = fs::read_dir(fixture.state().join("live")).unwrap();
        assert_eq!(files.count(), 1, "no temporary file");
    }
    // One that ends then is not listed.
    fixture.store.end(SID);
    assert_eq!(fixture.store.previous_sessions().len(), 0);
}

static SYNCS: AtomicUsize = AtomicUsize::new(0);

#[test]
fn a_file_is_synced_before_it_is_renamed() {
    let mut fixture = fixture(true, 7, 10);
    fixture.store.track(definition(SID, None), "i");
    fixture.store.disk.sync = |file| {
        SYNCS.fetch_add(1, Ordering::SeqCst);
        file.sync_all()
    };
    fixture.store.disk.rename = |from, to| {
        assert_eq!(SYNCS.load(Ordering::SeqCst), 1);
        assert_eq!(mode(from), 0o600);
        fs::rename(from, to)
    };
    fixture.store.flush(SID);
    assert_eq!(SYNCS.load(Ordering::SeqCst), 2, "then the directory");
    assert_eq!(mode(&fixture.live()), 0o600);
    assert_eq!(mode(&fixture.state().join("live")), 0o700);
    assert_eq!(mode(&fixture.state()), 0o700);
}

fn config(dir: &Path, persist: bool, days: i64) -> SessionPersistenceConfig {
    SessionPersistenceConfig {
        persist_capture: persist,
        previous_keep_days: days,
        previous_scrollback_lines: 5,
        state_dir: Some(dir.to_owned()),
    }
}

#[test]
fn the_configured_store() {
    let fixture = fixture(true, 0, 0);
    let build = |config: &SessionPersistenceConfig| {
        capture_state_from_config(config, fixture.clock.clone())
    };
    assert!(build(&SessionPersistenceConfig::default())
        .unwrap()
        .is_none());
    for (persist, days) in [(true, 0), (false, 7), (true, 7)] {
        let dir = fixture.dir.path().join(format!("s{persist}{days}"));
        for _ in 0..2 {
            let store = build(&config(&dir, persist, days)).unwrap().unwrap();
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(
                (store.persist(), store.keeps_previous()),
                (persist, days > 0)
            );
            assert_eq!(store.scrollback_lines(), if days > 0 { 5 } else { 0 });
        }
    }
    let refused = |config| build(&config).unwrap_err().to_string();
    let dir = fixture.dir.path().join("s");
    let mut nowhere = config(&dir, true, 0);
    nowhere.state_dir = None;
    assert!(refused(nowhere).starts_with("session_persistence.state_dir is required when "));
    let negative = refused(config(&dir, true, -1));
    assert_eq!(
        negative,
        "session_persistence.previous_keep_days is out of range"
    );
    let name = format!("session_persistence.state_dir {}", dir.display());
    fs::create_dir(&dir).unwrap();
    chmod(&dir, 0o755);
    assert_eq!(
        refused(config(&dir, true, 0)),
        format!("{name}: mode 0755, not 0700")
    );
    fs::remove_dir(&dir).unwrap();
    let not_ours = format!("{name}: not a directory this user owns");
    fs::write(&dir, b"x").unwrap();
    assert_eq!(refused(config(&dir, true, 0)), not_ours);
    fs::remove_file(&dir).unwrap();
    symlink(fixture.dir.path(), &dir).unwrap();
    assert_eq!(refused(config(&dir, true, 0)), not_ours);
    let deep = fixture.dir.path().join("a/s");
    let missing = format!(
        "session_persistence.state_dir {}: cannot create: ENOENT",
        deep.display()
    );
    assert_eq!(refused(config(&deep, true, 0)), missing);
}

#[test]
fn error_names() {
    assert_eq!(
        errno_name(&io::Error::from_raw_os_error(libc::EACCES)),
        "EACCES"
    );
    assert_eq!(errno_name(&io::Error::from_raw_os_error(9999)), "9999");
}
