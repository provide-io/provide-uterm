// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bounds and parameter validation on untrusted input.

use serde_json::{json, Value};

use super::test_support::*;
use super::*;

fn huge_screen() -> String {
    "a".repeat(MAX_SCREEN_BYTES + 1)
}

#[test]
fn oversized_screens_are_refused_everywhere() {
    let screen = huge_screen();
    let d = PromptDetector::new(pats(&json!([{"id": "p", "regex": "a"}])));
    let diag = d.detect_prompt_with_diagnostics(&snap(&screen));
    assert!(diag.match_.is_none());
    assert_eq!(
        diag.regex_matched_but_failed[0]["reason"],
        "screen_too_large"
    );
    assert!(d.prompt_fingerprint(&snap(&screen)).ends_with(":1:0:0:0"));

    let config = json!({"field": "f", "regex": "a"});
    assert_eq!(extract_kv(&screen, &config), None);
    let mut flow = FlowEngine::new(&RuleSet::new("g"));
    let err = flow.advance("f", &screen, None).unwrap_err();
    assert!(matches!(err, DetectionError::ScreenTooLarge(_)));

    let mut buffer = BufferManager::new(2).unwrap();
    let entry = buffer.add_screen(&snap(&screen));
    assert!(entry.screen.is_empty() && entry.snapshot.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let mut saver = ScreenSaver::new(dir.path(), "", true).unwrap();
    assert!(saver.save_screen(&snap(&screen), "", false).is_err());
}

#[test]
fn path_components_cannot_escape_the_screens_directory() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["..", ".", "a/b", "a\\b", "a\0b"] {
        assert!(ScreenSaver::new(dir.path(), bad, true).is_err(), "{bad:?}");
    }
    let mut saver = ScreenSaver::new(dir.path(), "ok", true).unwrap();
    assert!(saver.set_namespace("../x").is_err());
    assert_eq!(saver.namespace(), "ok");
    assert!(saver.save_screen(&snap("s"), "../../x", false).is_err());
    let hostile = obj(json!({"screen": "s", "screen_hash": "../../x"}));
    assert!(saver.save_screen(&hostile, "", false).is_err());
    assert_eq!(saver.get_saved_count(), 0);
}

#[test]
fn engine_parameters_are_validated() {
    let build = |b: DetectionEngineBuilder| b.build(RuleSet::new("g")).err();
    for builder in [
        DetectionEngine::builder().idle_threshold(f64::NAN),
        DetectionEngine::builder().idle_threshold(-1.0),
        DetectionEngine::builder().buffer_size(MAX_BUFFER_SIZE + 1),
    ] {
        assert!(matches!(
            build(builder),
            Some(DetectionError::InvalidParameter(_))
        ));
    }
    assert!(BufferManager::new(MAX_BUFFER_SIZE + 1).is_err());
}

#[test]
fn pattern_counts_and_sizes_are_capped() {
    let long = "a".repeat(MAX_PATTERN_BYTES + 1);
    let err = compile_py_regex(&long, "").unwrap_err();
    assert!(matches!(err.source, RegexFault::TooLong) && err.pattern.len() == 64);
    assert!(compile_py_regex("(?:a{1000}){1000}", "").is_err());
    assert!(compile_py_regex(&"{".repeat(MAX_PATTERN_BYTES), "").is_ok());

    let many = vec![obj(json!({"id": "p", "regex": "x"})); MAX_PATTERNS + 1];
    let d = PromptDetector::new(many.clone());
    assert_eq!(
        (d.compiled.len(), d.compile_failures().len()),
        (MAX_PATTERNS, 1)
    );
    assert!(PromptDetector::builder(many).strict(true).build().is_err());
}

#[test]
fn oversized_rulesets_are_rejected() {
    let big = vec![b' '; MAX_RULES_BYTES + 1];
    assert!(matches!(
        RuleSet::from_json(&big),
        Err(DetectionError::RulesLimit(_))
    ));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    std::fs::write(&path, &big).unwrap();
    assert!(RuleSet::from_json_file(&path).is_err());

    let steps: Vec<Value> = (0..=MAX_FLOW_ITEMS)
        .map(|_| json!({"id": "s", "kind": "noop"}))
        .collect();
    let rules = json!({"game": "g",
        "flows": [{"id": "f", "description": "", "steps": steps}]});
    let err = RuleSet::from_json(rules.to_string().as_bytes()).unwrap_err();
    assert!(err.to_string().contains("steps in a flow"));
}
