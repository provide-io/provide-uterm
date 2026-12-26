// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the reference's corpus `annotation`: its rules and masks, and what
//! they find.

#![cfg(test)]

use provide_uterm::annotation::{
    compile_pattern, event_types, mask_secrets, Annotation, AnnotationSpan, DetectionRule,
    PatternDetector, StreamingDetector, SECRET_MARKER, SECRET_MASK_PATTERNS,
};
use serde_json::{json, Value};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/annotation_golden.json"
);

fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn cases(value: &Value, count: usize) -> &Vec<Value> {
    let cases = value.as_array().unwrap();
    assert_eq!(cases.len(), count);
    cases
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn told(annotations: &[Annotation]) -> Value {
    let told = annotations.iter().map(|one| Value::Object(one.to_dict()));
    told.collect()
}

/// Python's blanks are spelled out in the patterns here.
#[test]
fn the_rules_are_the_references() {
    let golden = golden();
    let detector = PatternDetector::default();
    let rules = detector.rules().iter().map(|rule| {
        let pattern = rule.pattern.as_str();
        let pattern = pattern
            .replace(r"[^\s\x1C-\x1F]", r"\S")
            .replace(r"[\s\x1C-\x1F]", r"\s");
        json!({
            "rule_id": rule.rule_id,
            "label": rule.label,
            "pattern": pattern,
            "severity": rule.severity,
            "description_template": rule.description_template,
            "event_types": rule.event_types,
            "category": rule.category,
        })
    });
    let rules: Vec<Value> = rules.collect();
    for (ours, theirs) in rules.iter().zip(cases(&golden["rules"], 20)) {
        assert_eq!(ours, theirs);
    }
    let mut categories: Vec<&Value> = rules.iter().map(|rule| &rule["category"]).collect();
    categories.dedup();
    assert_eq!(json!(categories), golden["categories_in_order"]);
}

#[test]
fn scans() {
    let detector = PatternDetector::default();
    for case in cases(&golden()["scans"], 26) {
        let (kind, input) = (text(&case["event_type"]), text(&case["text"]));
        let (found, end) = detector.scan(kind, input, 7).unwrap();
        assert_eq!(told(&found), case["annotations"], "{}", case["name"]);
        assert_eq!(json!(end), case["match_end"], "{}", case["name"]);
        let detected = detector.detect(kind, input, 7).unwrap();
        assert_eq!(json!(detected == found), case["detect_matches_scan"]);
    }
}

/// What the last of `chunks` lets a stream find.
fn last_of(max_carry: usize, chunks: &[&str]) -> Value {
    let mut stream = StreamingDetector::new(PatternDetector::default(), max_carry).unwrap();
    let mut found = Vec::new();
    for (seq, chunk) in (0..).zip(chunks) {
        found = stream.detect("read", chunk, seq).unwrap();
    }
    told(&found)
}

#[test]
fn streams() {
    let golden = golden();
    for case in cases(&golden["streams"], 8) {
        let mut stream = StreamingDetector::new(PatternDetector::default(), 0).unwrap();
        for (seq, step) in (0..).zip(case["steps"].as_array().unwrap()) {
            let found = stream.detect("read", text(&step["chunk"]), seq).unwrap();
            assert_eq!(told(&found), step["annotations"], "{}", case["name"]);
        }
    }
    let carry = &golden["carry"];
    let empty = last_of(8, &["0123456789abcdef", ""]);
    assert_eq!(empty, carry["an_empty_chunk_produces_nothing"]);
    let bridged = last_of(0, &["AKIAABC", "DEFGHIJKL"]);
    assert_eq!(bridged, carry["without_a_reset_it_bridges"]);
    let mut stream = StreamingDetector::new(PatternDetector::default(), 0).unwrap();
    stream.detect("read", "AKIAABC", 0).unwrap();
    stream.reset();
    let forgotten = stream.detect("read", "DEFGHIJKL", 1).unwrap();
    assert_eq!(told(&forgotten), carry["a_reset_forgets_the_tail"]);
    // As much is carried by default as the reference says, and not more.
    let bound = usize::try_from(carry["default_max_carry"].as_u64().unwrap()).unwrap();
    let key = text(&golden["aws_key"]);
    let (start, end) = key.split_at(4);
    for (blanks, found) in [(bound - 4, 1), (bound - 3, 0)] {
        let spread = format!("{start}{}", " ".repeat(blanks));
        let rule = DetectionRule {
            pattern: compile_pattern("AKIA *ABC").unwrap(),
            ..rule("x", "x")
        };
        let detector = PatternDetector::new(vec![rule]);
        let mut stream = StreamingDetector::new(detector, 0).unwrap();
        stream.detect("read", &spread, 0).unwrap();
        assert_eq!(stream.detect("read", end, 1).unwrap().len(), found);
    }
    for (max_carry, name) in [(4, "too_small_to_bridge"), (64, "large_enough")] {
        let found = last_of(max_carry, &["zzzzAKIAABCDEFGH", "IJKL"]);
        assert_eq!(found, golden["bounded_carry"][name], "{name}");
    }
}

fn rule(pattern: &str, template: &str) -> DetectionRule {
    DetectionRule {
        rule_id: "t".into(),
        label: "test".into(),
        pattern: compile_pattern(pattern).unwrap(),
        severity: "low".into(),
        description_template: template.into(),
        event_types: event_types(&["read"]),
        category: "test".into(),
    }
}

#[test]
fn templates() {
    let golden = golden();
    let templates = &golden["templates"];
    let line = "a secret-value here";
    let long = "x".repeat(200);
    for (name, pattern, template, input) in [
        (
            "a_good_template",
            "secret-value",
            "found {match} in {event_type}",
            line,
        ),
        ("a_missing_key", "secret-value", "found {nonexistent}", line),
        ("a_positional_field", "secret-value", "found {0}", line),
        ("a_long_match_is_truncated", "x+", "found {match}", &*long),
    ] {
        let detector = PatternDetector::new(vec![rule(pattern, template)]);
        let found = detector.detect("read", input, 1).unwrap();
        assert_eq!(found[0].description, templates[name], "{name}");
    }
    let cut = text(&templates["a_long_match_is_truncated"]);
    let kept = json!(cut.len() - "found ".len());
    assert_eq!(kept, templates["truncate_at"]);
}

#[test]
fn masks() {
    let golden = golden();
    let masks = &golden["masks"];
    assert_eq!(masks["marker"], SECRET_MARKER);
    assert_eq!(masks["patterns"], json!(SECRET_MASK_PATTERNS));
    for case in cases(&masks["cases"], 32) {
        assert_eq!(mask_secrets(text(&case["text"])), case["masked"], "{case}");
    }
}

#[test]
fn an_annotation_as_it_is_told() {
    let golden = golden();
    let mut one = Annotation {
        label: "l".into(),
        description: "d".into(),
        severity: "s".into(),
        source: "src".into(),
        principal: "p".into(),
        ..Annotation::default()
    };
    assert_eq!(json!(one.to_dict()), golden["empty_annotation"]);
    one.span = Some(AnnotationSpan {
        from_seq: 1,
        to_seq: 2,
    });
    assert_eq!(json!(one.to_dict()), golden["annotation_with_span"]);
}
