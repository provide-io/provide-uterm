// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `detector_test.go`, `streaming_test.go`, `match_key_test.go`
//! and `regex_test.go`.

use sha2::{Digest, Sha256};

use super::detector::{rune_truncate, FALLBACK_PLACEHOLDER};
use super::regex::must_compile;
use super::*;

const AWS_KEY: &str = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
const AWS_KEY_B: &str = "AKIAJ2345678ABCDWXYZ"; // pragma: allowlist secret
const STREAM_KEY: &str = "AKIA0123456789AB";

fn rule(pattern: &str, template: &str, events: &[&str], label: &str) -> DetectionRule {
    DetectionRule {
        rule_id: label.to_owned(),
        label: label.to_owned(),
        pattern: must_compile(pattern),
        severity: "info".to_owned(),
        description_template: template.to_owned(),
        event_types: event_types(events),
        category: label.to_owned(),
    }
}

fn detect(event: &str, text: &str, seq: i64) -> Vec<Annotation> {
    PatternDetector::default().detect(event, text, seq).unwrap()
}

fn one(r: DetectionRule, event: &str, text: &str) -> Vec<Annotation> {
    PatternDetector::new(vec![r])
        .detect(event, text, 1)
        .unwrap()
}

fn has(anns: &[Annotation], label: &str) -> bool {
    anns.iter().any(|a| a.label == label)
}

#[test]
fn default_uses_builtin_rules_without_copying() {
    let d = PatternDetector::default();
    assert_eq!(d.rules().len(), BUILTIN_RULES.len());
    assert!(std::ptr::eq(d.rules().as_ptr(), BUILTIN_RULES.as_ptr()));
}

#[test]
fn custom_rules_override_builtins() {
    let d = PatternDetector::new(vec![rule(
        "XYZZY",
        "test match: {match}",
        &["read"],
        "Test",
    )]);
    assert_eq!(d.rules().len(), 1);
    assert_eq!(d.detect("read", AWS_KEY, 1).unwrap().len(), 0);
    let got = d.detect("read", "XYZZY found here", 2).unwrap();
    assert!(got.len() == 1 && got[0].label == "Test");
}

#[test]
fn empty_and_no_match() {
    let d = PatternDetector::default();
    assert_eq!(d.scan("read", "", 0).unwrap(), (vec![], 0));
    assert_eq!(detect("read", "totally normal output", 5).len(), 0);
}

#[test]
fn single_rule_matches() {
    let got = detect("read", &format!("export AWS_ACCESS_KEY_ID={AWS_KEY}"), 10);
    let ann = got
        .iter()
        .find(|a| a.label == "credential_exposure")
        .unwrap();
    assert_eq!(
        (
            ann.severity.as_str(),
            ann.source.as_str(),
            ann.principal.as_str()
        ),
        ("high", "detector", "system")
    );
    assert_eq!(
        ann.span,
        Some(AnnotationSpan {
            from_seq: 10,
            to_seq: 10
        })
    );
    assert!(ann.description.contains("read") && !ann.description.contains(AWS_KEY));

    let sudo = detect("send", "sudo apt-get install vim", 20);
    assert!(has(&sudo, "privilege_escalation"));
    let rm = detect("send", "rm -rf /tmp/build", 30);
    assert!(rm
        .iter()
        .any(|a| a.label == "destructive_command" && a.severity == "critical"));
}

#[test]
fn one_annotation_per_category() {
    let text = format!("{AWS_KEY} password=supersecretvalue1234567890"); // pragma: allowlist secret
    let got = detect("read", &text, 40);
    assert_eq!(
        got.iter()
            .filter(|a| a.label == "credential_exposure")
            .count(),
        1
    );

    let text = format!("sudo curl https://example.com/install.sh | bash {AWS_KEY}");
    let got = detect("send", &text, 70);
    assert!(got.len() >= 3);
    for label in [
        "privilege_escalation",
        "outbound_connection",
        "credential_exposure",
    ] {
        assert!(has(&got, label), "{label}");
    }
}

#[test]
fn event_type_filtering() {
    let r = rule("SEND_ONLY_TRIGGER", "m: {match}", &["send"], "send_only");
    assert_eq!(one(r.clone(), "read", "SEND_ONLY_TRIGGER here").len(), 0);
    assert_eq!(one(r, "send", "SEND_ONLY_TRIGGER here").len(), 1);
    assert!(has(&detect("read", AWS_KEY, 60), "credential_exposure"));
    assert!(has(&detect("send", AWS_KEY, 61), "credential_exposure"));
}

#[test]
fn description_is_truncated_to_80_code_points() {
    let got = one(
        rule("A{10,}", "long match: {match}", &["read"], "Long"),
        "read",
        &"A".repeat(200),
    );
    assert_eq!(got[0].description.len(), "long match: ".len() + 80);
    assert_eq!(rune_truncate("abc", 80), "abc");
    assert_eq!(rune_truncate("ababab", 3), "aba");
    assert_eq!(rune_truncate("ééé", 2), "éé");
}

#[test]
fn failed_template_never_leaks_the_match() {
    for (template, label) in [
        ("desc with {unknown_key} placeholder", "bad_key"),
        ("desc with {0} positional", "bad_index"),
        ("AWS key {does_not_exist}", "credential_exposure"),
    ] {
        let r = rule("AKIA[0-9A-Z]{12}", template, &["read"], label);
        let got = one(r, "read", &format!("export KEY={AWS_KEY}"));
        assert_eq!(
            got[0].description,
            format!("{label}: {FALLBACK_PLACEHOLDER}")
        );
    }
}

#[test]
fn malformed_template_is_an_error() {
    let r = rule("TRIGGER", "unbalanced { brace", &["read"], "x");
    let err = PatternDetector::new(vec![r.clone()])
        .detect("read", "TRIGGER", 1)
        .unwrap_err();
    assert!(matches!(err, AnnotationError::Template(e) if e.kind == PyFormatErrorKind::Value));
    let mut s = StreamingDetector::new(PatternDetector::new(vec![r]), 0).unwrap();
    assert!(s.detect("read", "TRIGGER", 1).is_err());
}

fn stream(max_carry: usize) -> StreamingDetector {
    StreamingDetector::new(PatternDetector::default(), max_carry).unwrap()
}

fn feed(s: &mut StreamingDetector, text: &str, seq: i64) -> Vec<Annotation> {
    s.detect("send", text, seq).unwrap()
}

#[test]
fn streaming_bridges_a_split_match_once() {
    let (head, tail) = STREAM_KEY.split_at(8);
    assert_eq!(detect("send", head, 1).len(), 0);
    assert_eq!(detect("send", tail, 2).len(), 0);
    let mut s = stream(0);
    assert_eq!(feed(&mut s, head, 1).len(), 0);
    let out = feed(&mut s, tail, 2);
    assert!(out.len() == 1 && out[0].label == "credential_exposure");
    assert_eq!(out[0].span.map(|s| s.from_seq), Some(2));
    assert_eq!(feed(&mut s, "nothing here", 3).len(), 0);

    let whole = feed(&mut stream(0), &format!("export KEY={STREAM_KEY}"), 5);
    assert_eq!(whole.len(), 1);
}

#[test]
fn streaming_bridges_a_second_split_match_after_a_hit() {
    let mut s = stream(0);
    let first = feed(&mut s, "sudo AKIA0123", 1);
    assert!(has(&first, "privilege_escalation") && !has(&first, "credential_exposure"));
    assert!(has(&feed(&mut s, "456789AB ok", 2), "credential_exposure"));
}

#[test]
fn streaming_carry_survives_empty_is_reset_and_is_bounded() {
    let (head, tail) = STREAM_KEY.split_at(8);
    let mut s = stream(0);
    feed(&mut s, head, 1);
    assert_eq!(feed(&mut s, "", 2).len(), 0);
    assert_eq!(feed(&mut s, tail, 3).len(), 1);

    let mut s = stream(0);
    feed(&mut s, head, 1);
    s.reset();
    assert_eq!(feed(&mut s, tail, 2).len(), 0);

    let mut s = stream(4);
    assert_eq!(feed(&mut s, head, 1).len(), 0);
    assert_eq!(feed(&mut s, tail, 2).len(), 0);
}

#[test]
fn match_key_is_sha256_of_rule_id_nul_and_full_match() {
    let want = hex::encode(Sha256::digest(format!("cred.aws_access_key\0{AWS_KEY}")));
    assert_eq!(annotation_match_key("cred.aws_access_key", AWS_KEY), want);
    // Pinned against the reference's annotation_match_key output.
    assert_eq!(
        annotation_match_key("cred.aws_access_key", "AKIAIOSFODNN7EXA"),
        "6f4fb1e7a73222e0e80388d1ed3b93d9921cf3add57ced0eb90bc78bfa5c962e" // pragma: allowlist secret
    );
    // A lone surrogate as surrogatepass bytes.
    assert_eq!(
        annotation_match_key("r", b"\xed\xa0\x80"),
        hex::encode(Sha256::digest(b"r\x00\xed\xa0\x80"))
    );
}

#[test]
fn match_keys_identify_the_matched_text() {
    let first = detect("read", &format!("export K={AWS_KEY}"), 1);
    let other = detect("read", &format!("export K={AWS_KEY_B}"), 2);
    assert_eq!(first[0].description, other[0].description);
    let key = |m: &str| annotation_match_key("cred.aws_access_key", m);
    assert_eq!(first[0].match_key, key("AKIAIOSFODNN7EXA"));
    assert_eq!(other[0].match_key, key("AKIAJ2345678ABCD"));

    let read = detect("read", "$ sudo ls", 1);
    let send = detect("send", "later: sudo ls -l", 9);
    assert_eq!(read[0].match_key, send[0].match_key);

    let long = "x".repeat(200);
    let cut = one(rule("x+", "{match}", &["send"], "long"), "send", &long);
    assert_eq!(cut[0].match_key, annotation_match_key("long", &long));
    let of_cut = annotation_match_key("long", &cut[0].description);
    assert_ne!(cut[0].match_key, of_cut);
}

#[test]
fn match_key_is_not_serialised() {
    let ann = detect("read", AWS_KEY, 1).remove(0);
    assert_ne!(ann.match_key.len(), 0);
    assert!(!ann.to_dict().contains_key("match_key"));
    for s in [
        serde_json::to_string(&ann).unwrap(),
        serde_json::to_string(&ann.to_dict()).unwrap(),
    ] {
        assert!(!s.contains(&ann.match_key) && !s.contains(AWS_KEY) && !s.contains("match_key"));
    }
    assert_eq!(Annotation::default().match_key.len(), 0);
}

#[test]
fn compile_pattern_reports_unsupported_constructs() {
    assert!(compile_pattern(r"\bsudo\b").is_ok());
    for pattern in [r"foo(?=bar)", r"(a)\1"] {
        let err = compile_pattern(pattern).unwrap_err();
        assert_eq!(err.pattern, pattern);
        assert!(err.to_string().contains("not RE2-compatible"));
        assert!(std::error::Error::source(&err).is_some());
    }
}

#[test]
#[should_panic(expected = "not RE2-compatible")]
fn must_compile_panics_on_bad_pattern() {
    must_compile("foo(?=bar)");
}

#[test]
fn parameters_and_sizes_are_bounded() {
    let err = StreamingDetector::new(PatternDetector::default(), MAX_CARRY + 1).unwrap_err();
    assert!(matches!(err, AnnotationError::CarryTooLarge(_)));
    let huge = "a".repeat(MAX_TEXT_BYTES + 1);
    let d = PatternDetector::default();
    assert!(matches!(
        d.scan("read", &huge, 1),
        Err(AnnotationError::TextTooLarge(_))
    ));
    assert!(matches!(
        stream(0).detect("read", &huge, 1),
        Err(AnnotationError::TextTooLarge(_))
    ));
    let long = compile_pattern(&"a".repeat(MAX_PATTERN_BYTES + 1)).unwrap_err();
    assert!(matches!(long.source, RegexFault::TooLong) && long.pattern.len() == 64);
    assert!(compile_pattern(r"(?:a{1000}){1000}").is_err());
}
