// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `saver_test.go`.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

use super::test_support::*;
use super::*;

fn sample() -> Snapshot {
    obj(json!({
        "screen": "Test screen content\nLine 2\nLine 3",
        "screen_hash": "abc123def456", // pragma: allowlist secret
        "captured_at": 1_700_000_000.0,
        "cursor": {"x": 10, "y": 5},
        "cols": 80, "rows": 25, "term": "ANSI",
    }))
}

fn saver(dir: &TempDir) -> ScreenSaver {
    ScreenSaver::new(dir.path(), "tradewars", true).unwrap()
}

fn save(s: &mut ScreenSaver, value: &Snapshot, prompt: &str, force: bool) -> Option<PathBuf> {
    s.save_screen(value, prompt, force).unwrap()
}

fn name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

fn text(path: Option<PathBuf>) -> String {
    std::fs::read_to_string(path.expect("saved")).unwrap()
}

#[test]
fn configuration_and_directories() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    assert!(s.enabled() && s.namespace() == "tradewars" && s.get_saved_count() == 0);
    s.set_enabled(false);
    assert!(!s.enabled());
    s.set_namespace("other_game").unwrap();
    let want = dir.path().join("games/other_game/screens");
    assert_eq!(s.get_screens_dir(), want);
    s.set_namespace("").unwrap();
    assert_eq!(s.get_screens_dir(), dir.path().join("shared/screens"));
}

#[test]
fn saves_content_and_prompt_id() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    let path = save(&mut s, &sample(), "prompt.warp", false).unwrap();
    assert_eq!(path.parent().unwrap(), s.get_screens_dir());
    assert!(name(&path).ends_with("-abc123de-prompt.warp.txt"));
    assert_eq!(s.get_saved_count(), 1);
    let body = text(Some(path));
    for want in [
        "SCREEN CAPTURE",
        "Hash: abc123def456",
        "Cursor: (10, 5)",
        "Size: 80x25",
        "Terminal: ANSI",
        "Prompt ID: prompt.warp",
        "Test screen content",
    ] {
        assert!(body.contains(want), "{want}");
    }
}

#[test]
fn disabled_and_missing_data_do_not_save() {
    let dir = tempdir().unwrap();
    let mut off = ScreenSaver::new(dir.path(), "tradewars", false).unwrap();
    assert_eq!(save(&mut off, &sample(), "", false), None);
    let mut s = saver(&dir);
    for value in [
        json!({"screen_hash": "abc123"}),
        json!({"screen": "content"}),
        json!({"screen": "", "screen_hash": "abc123"}),
    ] {
        assert_eq!(save(&mut s, &obj(value), "", false), None);
    }
    assert_eq!(s.get_saved_count() + off.get_saved_count(), 0);
}

#[test]
fn duplicates_force_and_clear() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    let first = save(&mut s, &sample(), "", false).unwrap();
    assert_eq!(save(&mut s, &sample(), "", false), None);
    let forced = save(&mut s, &sample(), "", true).unwrap();
    assert!(first != forced && name(&forced).contains("-dup1"));
    assert_eq!(s.get_saved_count(), 1);
    s.clear_saved_hashes();
    assert_eq!(s.get_saved_count(), 0);
    assert_eq!(save(&mut s, &sample(), "", false), Some(first));
}

#[test]
fn metadata_variants() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    let full = obj(json!({
        "screen": "content", "screen_hash": "hash1", "captured_at": 1_700_000_000.0,
        "prompt_detected": {"input_type": "single_key", "is_idle": true},
        "cursor_at_end": true, "time_since_last_change": 2.5,
    }));
    let body = text(save(&mut s, &full, "prompt.command", false));
    for want in [
        "Input Type: single_key",
        "Idle: True",
        "Cursor at End: True",
        "Time Since Last Change: 2.50s",
        "Cursor: (0, 0)",
    ] {
        assert!(body.contains(want), "{want}");
    }
    let empty = obj(json!({
        "screen": "c", "screen_hash": "h2", "captured_at": 1_700_000_000.0,
        "prompt_detected": {}, "cursor_at_end": false,
    }));
    let body = text(save(&mut s, &empty, "", false));
    for want in ["Input Type: unknown", "Idle: False", "Cursor at End: False"] {
        assert!(body.contains(want), "{want}");
    }
}

#[test]
fn unique_short_hash_and_missing_captured_at() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    for i in 0..5 {
        let value = obj(json!({"screen": "S", "screen_hash": "h".repeat(i + 1),
            "captured_at": 1_700_000_000.0}));
        assert!(save(&mut s, &value, "", false).is_some());
    }
    assert_eq!(s.get_saved_count(), 5);
    let short = obj(json!({"screen": "c", "screen_hash": "abc", "captured_at": 1.0}));
    assert!(name(&save(&mut s, &short, "", false).unwrap()).contains("-abc."));
    let untimed = obj(json!({"screen": "c", "screen_hash": "deadbeef99"}));
    assert!(save(&mut s, &untimed, "", false).is_some());
}

#[test]
fn write_failure_does_not_record_the_hash() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    s.set_writer(Box::new(|_, _| Err(std::io::Error::other("disk full"))));
    assert!(s.save_screen(&sample(), "", false).is_err());
    assert_eq!(s.get_saved_count(), 0);
    s.set_writer(Box::new(|path, content| std::fs::write(path, content)));
    assert!(save(&mut s, &sample(), "", false).is_some());
    assert_eq!(s.get_saved_count(), 1);
}

#[test]
fn dup_exhaustion_and_mkdir_failure() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    let first = save(&mut s, &sample(), "", false).unwrap();
    let stem = first.file_stem().unwrap().to_string_lossy().into_owned();
    for i in 1..10_000 {
        let taken = s.get_screens_dir().join(format!("{stem}-dup{i}.txt"));
        std::fs::File::create(taken).unwrap();
    }
    let err = s.save_screen(&sample(), "", true).unwrap_err();
    assert!(err.to_string().contains("10,000"));

    let blocked = tempdir().unwrap();
    std::fs::write(blocked.path().join("games"), Value::Null.to_string()).unwrap();
    assert!(saver(&blocked).save_screen(&sample(), "", false).is_err());
}

#[test]
fn timestamps_are_local_and_out_of_range_falls_back() {
    let dir = tempdir().unwrap();
    let mut s = saver(&dir);
    let path = save(&mut s, &sample(), "", false).unwrap();
    // 2023-11-14 22:13:20 UTC lands on one of two dates in any zone.
    let file = name(&path);
    assert!(file.starts_with("20231114-") || file.starts_with("20231115-"));
    let body = text(Some(path));
    let line = body.lines().find(|l| l.starts_with("Timestamp: ")).unwrap();
    assert_eq!(line.len(), "Timestamp: 2023-11-14 22:13:20".len());

    let absurd = obj(json!({"screen": "c", "screen_hash": "far", "captured_at": 1e300}));
    let file = name(&save(&mut s, &absurd, "", false).unwrap());
    assert!(file.starts_with("19700101-") || file.starts_with("19691231-"));
}
