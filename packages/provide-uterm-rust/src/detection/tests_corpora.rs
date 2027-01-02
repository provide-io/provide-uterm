// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The shared corpora of extraction, searching and saved screens.

use std::path::Path;

use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde_json::{json, Map, Value};

use super::compat::trunc_i64;
use super::extractor::convert_type;
use super::test_support::obj;
use super::*;

const EXTRACTOR: &str = include_str!("../../../provide-uterm-ts/testdata/extractor_golden.json");
const SAVER: &str = include_str!("../../../provide-uterm-ts/testdata/saver_golden.json");
const SEARCH: &str = include_str!("../../../provide-uterm-ts/testdata/pysearch_golden.json");
const ESCAPE: &str = include_str!("../../../provide-uterm-ts/testdata/pyescape_golden.json");

fn rows<'a>(corpus: &'a Value, section: &str, count: usize) -> &'a [Value] {
    let rows = corpus[section].as_array().unwrap();
    assert_eq!(rows.len(), count, "{section}");
    rows
}

fn as_value(extracted: Option<Map<String, Value>>) -> Value {
    extracted.map_or(Value::Null, Value::Object)
}

#[test]
fn values_are_read_as_the_reference_reads_them() {
    let corpus: Value = serde_json::from_str(EXTRACTOR).unwrap();
    let mut differ = Vec::new();
    for row in rows(&corpus, "convert", 34) {
        let read = convert_type(
            row["value"].as_str().unwrap(),
            row["type"].as_str().unwrap(),
        );
        // JSON has no infinity and no NaN, so such a field is left out.
        let has_a_form = row.get("is_infinite").is_none() && row.get("is_nan").is_none();
        let want = (row["ok"] == true && has_a_form).then(|| row["value_out"].clone());
        if read != want {
            differ.push(format!("{}: {read:?}", row["name"]));
        }
    }
    for row in rows(&corpus, "single", 25) {
        let read =
            extract_kv_with_validation(row["screen"].as_str().unwrap(), &row["config"], false);
        let read = as_value(read);
        let want = if row["name"] == "an infinity" {
            &Value::Null
        } else {
            &row["result"]
        };
        if read != *want {
            differ.push(format!("{}: {read}", row["name"]));
        }
    }
    let unvalidated = rows(&corpus, "unvalidated", 35);
    for (row, plain) in rows(&corpus, "extract", 35).iter().zip(unvalidated) {
        let screen = row["screen"].as_str().unwrap();
        let read = as_value(extract_kv(screen, &row["config"]));
        let unchecked = as_value(extract_kv_with_validation(screen, &row["config"], false));
        if read != row["result"] || unchecked != plain["result"] {
            differ.push(format!("{}: {read} {unchecked}", row["name"]));
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}

#[test]
fn patterns_find_what_the_reference_finds() {
    let corpus: Value = serde_json::from_str(SEARCH).unwrap();
    let mut differ = Vec::new();
    for row in rows(&corpus, "cases", 26) {
        let flags = if row["ignore_case"] == true {
            "mi"
        } else {
            "m"
        };
        let pattern = compile_py_regex(row["pattern"].as_str().unwrap(), flags).unwrap();
        let subject = row["subject"].as_str().unwrap();
        for start in ["start", "second_start"] {
            let found = pattern.find(subject);
            let at = found.map(|found| subject.get(..found.start()).unwrap().chars().count());
            let text = found.map(|found| found.as_str());
            if json!([at, text, found.is_some()])
                != json!([row[start], row["text"], row["matched"]])
            {
                differ.push(format!("{}: {at:?} {text:?}", row["name"]));
            }
        }
    }
    for row in rows(&corpus, "invalid", 2) {
        if compile_py_regex(row["pattern"].as_str().unwrap(), "m").is_ok() {
            differ.push(row["name"].to_string());
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}

/// Its `surrogates` have no counterpart: a string here has none.
#[test]
fn text_is_escaped_and_encoded_as_the_reference_does_it() {
    let corpus: Value = serde_json::from_str(ESCAPE).unwrap();
    for row in rows(&corpus, "escape", 31) {
        let value = row["value"].as_str().unwrap();
        assert_eq!(py_regex_escape(value), row["escaped"], "{}", row["name"]);
    }
    for row in rows(&corpus, "encode", 7) {
        assert_eq!(
            json!(row["value"].as_str().unwrap().as_bytes()),
            row["bytes"]
        );
    }
}

/// `text` of the corpus, which was written in UTC, in the time zone of this
/// machine.
fn in_local_time(text: &str, captured_at: &Value) -> String {
    let at = Timestamp::from_second(trunc_i64(captured_at.as_f64().unwrap())).unwrap();
    let mut text = text.to_owned();
    for format in ["%Y%m%d-%H%M%S", "%Y-%m-%d %H:%M:%S"] {
        let there = at
            .to_zoned_datetime(TimeZone::UTC)
            .strftime(format)
            .to_string();
        let here = at
            .to_zoned_datetime(TimeZone::system())
            .strftime(format)
            .to_string();
        text = text.replace(&there, &here);
    }
    text
}

fn saver(dir: &Path, namespace: &str) -> ScreenSaver {
    ScreenSaver::new(dir, namespace, true).unwrap()
}

/// The name of the file a screen was saved in.
fn saved(saver: &mut ScreenSaver, snapshot: &Value, force: bool) -> Value {
    let path = saver
        .save_screen(&obj(snapshot.clone()), "", force)
        .unwrap();
    json!(path.map(|path| path.file_name().unwrap().to_str().unwrap().to_owned()))
}

#[test]
fn a_saved_screen_reads_as_the_reference_writes_it() {
    let corpus: Value = serde_json::from_str(SAVER).unwrap();
    for row in rows(&corpus, "headers", 18) {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = obj(row["snapshot"].clone());
        let prompt = row["prompt_id"].as_str().unwrap_or_default();
        let path = saver(dir.path(), "").save_screen(&snapshot, prompt, false);
        let path = path.unwrap().unwrap();
        let local = |key: &str| in_local_time(row[key].as_str().unwrap(), &snapshot["captured_at"]);
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            local("filename")
        );
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, local("content"), "{}", row["name"]);
    }
    for row in rows(&corpus, "refused", 3) {
        let dir = tempfile::tempdir().unwrap();
        let saved = saved(&mut saver(dir.path(), ""), &row["snapshot"], false);
        assert_eq!((&row["saved"], saved), (&json!(false), Value::Null));
    }
    assert_eq!(corpus["no_captured_at_saves"], true);
    let dir = tempfile::tempdir().unwrap();
    let no_time = json!({"screen": "x", "screen_hash": "deadbeefcafe"}); // pragma: allowlist secret
    assert!(saved(&mut saver(dir.path(), ""), &no_time, false).is_string());
}

#[test]
fn a_screen_is_saved_when_the_reference_saves_it() {
    let corpus: Value = serde_json::from_str(SAVER).unwrap();
    let (base, want) = (&corpus["base"], &corpus["behaviour"]);
    let named = |key: &str| {
        json!(in_local_time(
            want[key].as_str().unwrap(),
            &base["captured_at"]
        ))
    };
    let dir = tempfile::tempdir().unwrap();
    let mut once = saver(dir.path(), "");
    assert_eq!(saved(&mut once, base, false), named("first_filename"));
    assert_eq!(saved(&mut once, base, false), want["saved_twice"]);
    assert_eq!(saved(&mut once, base, true), named("forced_filename"));
    assert_eq!(saved(&mut once, base, true), named("forced_again_filename"));
    let mut other = base.clone();
    other["screen"] = json!("other");
    other["screen_hash"] = json!("9999");
    assert_eq!(saved(&mut once, &other, false), named("other_filename"));
    assert_eq!(json!(once.get_saved_count()), want["count_after_three"]);
    once.set_enabled(false);
    assert_eq!(saved(&mut once, base, true), want["disabled"]);
    assert_eq!(saved(&mut once, base, true), want["off_result"]);

    let dir = tempfile::tempdir().unwrap();
    let mut cleared = saver(dir.path(), "");
    saved(&mut cleared, base, false);
    assert_eq!(json!(cleared.get_saved_count()), want["count_before_clear"]);
    cleared.clear_saved_hashes();
    assert_eq!(json!(cleared.get_saved_count()), want["count_after_clear"]);
    // Its own file is there already, and it was not forced.
    assert_eq!(saved(&mut cleared, base, false), named("resaved_filename"));

    let tail = |saver: &ScreenSaver| {
        let within = saver.get_screens_dir();
        let within = within.strip_prefix(dir.path()).unwrap();
        json!(within
            .iter()
            .map(|part| part.to_str().unwrap())
            .collect::<Vec<_>>())
    };
    assert_eq!(
        tail(&saver(dir.path(), "tw2002")),
        want["namespaced_dir_tail"]
    );
    let mut renamed = saver(dir.path(), "");
    assert_eq!(tail(&renamed), want["shared_dir_tail"]);
    assert_eq!(tail(&renamed), want["empty_namespace_tail"]);
    renamed.set_namespace("other").unwrap();
    assert_eq!(tail(&renamed), want["namespaced_dir_tail_after_rename"]);
}
