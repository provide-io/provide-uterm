// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `detector_test.go` and `detector_fallback_test.go`.

use serde_json::{json, Value};

use super::detector::{match_from_pattern, resolve_negative_regex};
use super::test_support::*;
use super::*;

fn patterns() -> Vec<Pattern> {
    pats(&json!([
        {"id": "prompt.login", "regex": "Enter your name:", "input_type": "multi_key",
         "eol_pattern": "$"},
        {"id": "prompt.password", "regex": "Password:", "input_type": "multi_key",
         "eol_pattern": "$"},
    ]))
}

fn detector(value: &Value) -> PromptDetector {
    PromptDetector::new(pats(value))
}

fn id(d: &PromptDetector, s: &Snapshot) -> Option<String> {
    d.detect_prompt(s).map(|m| m.prompt_id)
}

fn strict(value: &Value) -> Result<PromptDetector, DetectorPatternCompileError> {
    PromptDetector::builder(pats(value)).strict(true).build()
}

#[test]
fn matches_in_region_and_case_sensitively() {
    let d = PromptDetector::new(patterns());
    let m = d.detect_prompt(&snap("Welcome\nEnter your name:")).unwrap();
    assert_eq!(
        (m.prompt_id.as_str(), m.eol_pattern.as_str()),
        ("prompt.login", "$")
    );
    assert!(d.detect_prompt(&snap("Just some text")).is_none());
    assert!(d.detect_prompt(&snap("ENTER YOUR NAME:")).is_none());
    let hit = d.detect_prompt_with_diagnostics(&snap("Enter your name:"));
    assert!(hit.match_.is_some());
    let miss = d.detect_prompt_with_diagnostics(&snap("nothing here"));
    assert!(miss.match_.is_none());
}

#[test]
fn negative_match_excludes_case_insensitively() {
    let d = detector(&json!([{"id": "prompt.buy", "regex": "which item",
        "negative_match": {"pattern": "stardock", "match_mode": "regex"}}]));
    assert_eq!(id(&d, &snap("stardock\nwhich item")), None);
    assert_eq!(id(&d, &snap("STARDOCK STATION\nwhich item")), None);
    assert_eq!(
        id(&d, &snap("shop\nwhich item")).as_deref(),
        Some("prompt.buy")
    );

    let diag = d.detect_prompt_with_diagnostics(&snap("stardock\nwhich item"));
    assert!(diag.match_.is_none());
    let failed = &diag.regex_matched_but_failed[0];
    assert_eq!(failed["reason"], "negative_match");
    assert_eq!(failed["negative_pattern"], "stardock");
}

#[test]
fn invalid_negative_regex_is_ignored() {
    let d = detector(&json!([{"id": "p", "regex": "which item", "negative_regex": "[bad"}]));
    assert!(d.detect_prompt(&snap("which item")).is_some());
}

#[test]
fn normalizer_affects_fingerprint() {
    let d = PromptDetector::builder(patterns())
        .normalizer(|s| s.replace("name", "NAME"))
        .build()
        .unwrap();
    let (a, b) = (snap("Enter your name:"), snap("Enter your NAME:"));
    assert_eq!(d.prompt_fingerprint(&a), d.prompt_fingerprint(&b));
    let plain = PromptDetector::new(patterns());
    assert_ne!(plain.prompt_fingerprint(&a), plain.prompt_fingerprint(&b));
}

#[test]
fn reload_add_and_count() {
    let mut d = PromptDetector::new(Vec::new());
    assert!(d.detect_prompt(&snap("Enter your name:")).is_none());
    d.reload_patterns(patterns()).unwrap();
    assert!(d.detect_prompt(&snap("Enter your name:")).is_some());
    assert_eq!(d.pattern_count(), 2);
    d.add_pattern(obj(json!({"id": "p.new", "regex": "New prompt"})))
        .unwrap();
    assert_eq!(d.pattern_count(), 3);
    assert_eq!(id(&d, &snap("New prompt")).as_deref(), Some("p.new"));
}

#[test]
fn bad_patterns_are_skipped_and_recorded() {
    let d = detector(&json!([
        {"id": "bad.pattern", "regex": "[invalid("},
        {"id": "missing.regex"},
        {"id": "good.pattern", "regex": "Enter your name:"},
    ]));
    assert_eq!(d.pattern_count(), 3);
    let compiled: Vec<&Value> = d.compiled.iter().map(|c| &c.pattern["id"]).collect();
    assert_eq!(compiled, [&json!("good.pattern")]);
    let ids: Vec<&Value> = d.compile_failures().iter().map(|f| &f["id"]).collect();
    assert_eq!(ids, [&json!("bad.pattern"), &json!("missing.regex")]);

    let all_bad = detector(&json!([{"id": "a", "regex": "[bad"}, {"id": "b", "regex": "(x"}]));
    assert!(all_bad.compiled.is_empty());
    assert!(PromptDetector::new(patterns())
        .compile_failures()
        .is_empty());
}

#[test]
fn strict_mode() {
    let err = strict(&json!([{"id": "bad.pattern", "regex": "[invalid("}]));
    let err = err.err().unwrap();
    assert!(err.to_string().contains("bad.pattern"));
    assert_eq!(err.failures.len(), 1);
    let err = strict(&json!([{"id": "missing.regex"}])).err().unwrap();
    assert!(err.to_string().contains("missing.regex"));
    let err = strict(&json!([
        {"id": "a", "regex": "[bad"},
        {"id": "b", "regex": "(unclosed"},
        {"id": "c", "regex": "\\1invalidbackref"},
    ]));
    let err = err.err().unwrap();
    assert!(err.to_string().contains("3 pattern(s) failed"));

    let mut d = strict(&json!([{"id": "good", "regex": "Hello"}])).unwrap();
    assert!(d.compile_failures().is_empty());
    let bad = pats(&json!([{"id": "bad", "regex": "[oops"}]));
    assert!(d.reload_patterns(bad).is_err());
    assert_eq!(d.pattern_count(), 1);
    assert!(d.detect_prompt(&snap("Hello")).is_some());
}

#[test]
fn prompt_regions() {
    let full = DEFAULT_PROMPT_REGION_TAIL_LINES;
    let three = "line 0\nline 1\nline 2";
    let last_two = "line 1\nline 2";
    let at = |screen: &str, y: Value| json!({"screen": screen, "cursor": {"y": y}});
    for (value, tail, want, inside) in [
        (json!({"screen": "", "cursor": {}}), full, "", false),
        (json!({}), full, "", false),
        (at("   \n   \n   ", json!(0)), full, "   ", true),
        (
            at("top\nprompt>\n   \n\t", json!(1)),
            12,
            "top\nprompt>",
            true,
        ),
        (at("old\nactive>\n   ", json!(1)), 1, "active>", true),
        (at(three, json!(2)), 1, "line 2", true),
        (at("a\nb", json!(1)), 0, "b", true),
        (at(three, json!(1)), 2, last_two, true),
        (at(three, json!(2)), 2, last_two, true),
        (at(three, json!(0)), 2, last_two, false),
        (at("Hello\nWorld", json!("no")), full, "Hello\nWorld", true),
        (json!({"screen": "Only prompt"}), full, "Only prompt", true),
    ] {
        let got = prompt_region(&obj(value.clone()), tail);
        assert_eq!(got, (want.to_owned(), inside), "{value}");
    }
}

#[test]
fn normalize_region() {
    let fixed: Normalizer = std::sync::Arc::new(|_: &str| "NORMALIZED".to_owned());
    assert_eq!(normalize_prompt_region("Hello", Some(&fixed)), "NORMALIZED");
    assert_eq!(normalize_prompt_region("", Some(&fixed)), "");
    assert_eq!(normalize_prompt_region("as-is", None), "as-is");
}

#[test]
fn fingerprint_cursor_and_flags() {
    let d = PromptDetector::new(Vec::new());
    let mut s = snap("some text");
    s.insert("cursor".into(), json!({"x": 10, "y": 20}));
    assert!(d.prompt_fingerprint(&s).ends_with(":10:20"));
    s.insert("cursor".into(), json!({"x": "bad", "y": null}));
    assert!(d.prompt_fingerprint(&s).ends_with(":0:0"));
    s.remove("cursor");
    assert!(d.prompt_fingerprint(&s).ends_with(":0:0"));

    s.insert("cursor_at_end".into(), json!(false));
    s.insert("has_trailing_space".into(), json!(true));
    let fp = d.prompt_fingerprint(&s);
    let parts: Vec<&str> = fp.split(':').collect();
    assert_eq!((parts.len(), parts[1], parts[2]), (5, "0", "1"));
    assert_eq!(parts[0].len(), 64);
}

#[test]
fn negative_regex_resolution() {
    let resolve = |v: Value| resolve_negative_regex(&obj(v));
    let nm = |p: &str, mode: &str| {
        resolve(json!({"negative_match": {"pattern": p, "match_mode": mode}}))
    };
    let got = resolve(json!({"negative_regex": "stardock"}));
    assert_eq!(got.as_deref(), Some("stardock"));
    let got = nm("stardock.station", "contains");
    assert_eq!(got.as_deref(), Some(r"stardock\.station"));
    assert_eq!(nm("Stardock", "exact").as_deref(), Some("^Stardock$"));
    assert_eq!(nm(r"star\w+", "regex").as_deref(), Some(r"star\w+"));
    let default_mode = resolve(json!({"negative_match": {"pattern": "star"}}));
    assert_eq!(default_mode.as_deref(), Some("star"));
    let no_pattern = resolve(json!({"negative_match": {"match_mode": "regex"}}));
    assert_eq!(no_pattern.as_deref(), Some(""));
    assert_eq!(resolve(json!({"negative_match": "banner"})), None);
    assert_eq!(resolve(json!({"id": "foo", "regex": "X"})), None);
}

fn tall(first: &str, trailing: bool, cursor_at_end: bool) -> Snapshot {
    let filler = format!("{}line", "line\n".repeat(24));
    obj(json!({
        "screen": format!("{first}\n{filler}"), "screen_hash": "abc",
        "cursor_at_end": cursor_at_end, "has_trailing_space": trailing,
        "cursor": {"y": 0, "x": 0},
    }))
}

#[test]
fn cursor_miss_and_full_screen_fallback() {
    let d = detector(&json!([{"id": "prompt.login", "regex": "Enter your name:",
        "expect_cursor_at_end": true}]));
    let diag = d.detect_prompt_with_diagnostics(&tall("Enter your name:", false, false));
    assert!(diag.match_.is_none());
    let failed = &diag.regex_matched_but_failed;
    assert!(failed.iter().any(|r| r["reason"] == "cursor_position"));
    let fallback = tall("Enter your name:", true, false);
    assert_eq!(id(&d, &fallback).as_deref(), Some("prompt.login"));
    let outside = tall("Enter your name:", false, true);
    assert_eq!(id(&d, &outside).as_deref(), Some("prompt.login"));
    let empty = obj(json!({"screen": "", "cursor_at_end": true}));
    assert!(d.detect_prompt(&empty).is_none());
}

#[test]
fn cursor_miss_candidate_keeps_kv_extract() {
    let kv = json!([{"field": "score", "regex": r"Score:\s+(\d+)", "type": "int"}]);
    let d = detector(&json!([{"id": "p", "regex": "Score:", "kv_extract": kv}]));
    let m = d.detect_prompt(&tall("Score: 100", true, false)).unwrap();
    assert_eq!(m.kv_extract, kv);
}

#[test]
fn no_cursor_requirement_matches_when_cursor_not_at_end() {
    let d = detector(&json!([{"id": "p.more", "regex": "more", "expect_cursor_at_end": false}]));
    let s = snap_for("press any key for more", false, 0);
    assert_eq!(id(&d, &s).as_deref(), Some("p.more"));
}

#[test]
fn match_defaults() {
    let m = match_from_pattern(&obj(json!({"id": "x", "regex": "r"})));
    assert_eq!(m.input_type, "multi_key");
    assert_eq!(m.eol_pattern, r"[\r\n]+");
    assert!(m.kv_extract.is_null());
}
