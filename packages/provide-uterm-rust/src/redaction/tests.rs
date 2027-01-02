// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unit tests ported from Go `redaction` and the `StreamRedactor` cases of Go
//! `hub`. Where `RE2` made Go differ, the expectation is `CPython`'s (recorded with
//! `uv run python` against `provide.uterm.server.bridge.hub.redaction`).

use serde_json::{json, Value};

use super::*;

fn rules(list: &[(&str, &str)]) -> StreamRedactor {
    let rules: Vec<RedactionRule> = list
        .iter()
        .map(|(p, r)| RedactionRule::new(*p, *r))
        .collect();
    StreamRedactor::new(&rules).expect("within limits")
}

fn secret() -> Redactor {
    make_redactor(&[r"S3cret\w*"]).expect("pattern")
}

fn structure(value: &Value, key_aware: bool, max_depth: Option<usize>) -> Value {
    let options = StructureOptions {
        key_aware,
        max_depth,
    };
    redact_structure(value, &secret(), options)
}

fn nest(depth: usize, leaf: &str, list: bool) -> Value {
    (0..depth).fold(json!(leaf), |v, _| {
        // Built directly: `json!` would deep-copy `v` at every level.
        if list {
            Value::Array(vec![v])
        } else {
            Value::Object([("k".to_owned(), v)].into_iter().collect())
        }
    })
}

fn innermost(mut value: &Value) -> (usize, &Value) {
    let mut levels = 0;
    while value.is_array() || value.is_object() {
        value = if value.is_array() {
            &value[0]
        } else {
            &value["k"]
        };
        levels += 1;
    }
    (levels, value)
}

#[test]
fn make_redactor_cases() {
    let identity = make_redactor::<&str>(&[]).expect("empty");
    assert_eq!(identity("secret token=abc"), "secret token=abc");
    let r = make_redactor(&[r"token=\S+", r"\d{4}-\d{4}"]).expect("patterns");
    assert_eq!(
        r("token=abc card 1234-5678 token=def"),
        "[REDACTED] card [REDACTED] [REDACTED]"
    );
    let err = make_redactor(&["("]).err().expect("invalid");
    assert!(err.to_string().starts_with("invalid redaction pattern"));
    assert_eq!(redact_text("plain", None), "plain");
    let a = make_redactor(&["a+"]).expect("a+");
    assert_eq!(redact_text("baab", Some(&a)), "b[REDACTED]b");
}

#[test]
fn stream_engine_matches_python() {
    let none = StreamRedactor::new(&[]).expect("empty");
    assert_eq!(none.redact("AKIAIOSFODNN7EXAMPLE"), "AKIAIOSFODNN7EXAMPLE"); // pragma: allowlist secret
    let lookaround = rules(&[(r"foo(?=bar)baz", "X"), (r"(?<=a)b", "Y")]);
    assert_eq!(lookaround.redact("foobarbaz ab"), "foobarbaz aY");
    let mixed = rules(&[(r"(?<=x)bad", "[BAD]"), ("secret", "[OK]")]);
    assert_eq!(mixed.redact("xbad and secret"), "x[BAD] and [OK]");
    let invalid = rules(&[("(", "[BAD]"), ("secret", "[OK]")]);
    assert_eq!(invalid.redact("( and secret"), "( and [OK]");
}

#[test]
fn stream_lookahead_and_empty_matches_match_python() {
    let cases = [
        (r"foo(?=bar)", "foobar foo", "Xbar foo"),
        (r"a.*?(?=;)", "ab;cd;", "X;cd;"),
        (r"x\d(?=x)", "x1x2x", "XXx"),
        (r"k=(\S+?)(?=,|$)", "k=v1,k=v2", "X,X"),
        (r"(?i:pw=([^ ]+?)(?=\s|$))", "PW=a pw=b", "X X"),
        (r"(?=x)", "axbx", "aXxbXx"),
        (r"(?=$)", "ab", "abX"),
        (r"a[)](?=b)", "a)b a)c", "Xb a)c"),
        ("a*", "baab", "XbXXbX"),
        ("x?", "abc", "XaXbXcX"),
        (r"secret$", "secret\n", "X\n"),
        (r"secret$", "secret\n\n", "secret\n\n"),
    ];
    for (pattern, input, want) in cases {
        assert_eq!(rules(&[(pattern, "X")]).redact(input), want, "{pattern}");
    }
}

#[test]
fn stream_replacement_selection() {
    let r = rules(&[(r"tok=(\w+)(?=;)", "[TOK]"), ("secret", "[S]")]);
    assert_eq!(r.redact("tok=abc; secret tok=def"), "[TOK]; [S] tok=def");
    let literal = rules(&[("foo", "$1-X"), ("bar", "$1-X")]);
    assert_eq!(literal.redact("foo bar baz"), "$1-X $1-X baz");
    let groups = rules(&[("a(b)(c)", "[ABC]"), ("xyz", "[XYZ]")]);
    assert_eq!(groups.redact("abc then xyz"), "[ABC] then [XYZ]");
    assert_eq!(groups.redact("zzz"), "zzz");
    // An explicit empty replacement deletes, as in the reference.
    assert_eq!(rules(&[("pw", "")]).redact("my pw here"), "my  here");
}

#[test]
fn engine_giving_up_redacts_the_rest() {
    // The optimizer can now prove this input has no match without using
    // the backtracking budget. Exercise the actual error path explicitly.
    let pattern = r"(?:a|a)*(?=c)";
    let hostile = PyPattern::compile(pattern, 10, false).expect("pattern");
    let text = format!("keep {}", "a".repeat(40));
    assert!(hostile.find_from(&text, 0).is_err());
    assert_eq!(hostile.replace_all(&text, "[X]"), "[X]");
    assert_eq!(hostile.find(&text), None);
}

#[test]
fn python_character_classes() {
    // A combining mark is not a word character to Python, so \b holds after it.
    let r = rules(&[(r"\btoken\b", "X")]);
    assert_eq!(r.redact("e\u{301}token"), "e\u{301}X");
    // U+00B2 is alphanumeric to Python only.
    assert_eq!(r.redact("\u{b2}token"), "\u{b2}token");
    // U+001C is whitespace to Python.
    let s = rules(&[(r"pw=\S+", "X")]);
    assert_eq!(s.redact("pw=ab\u{1c}cd"), "X\u{1c}cd");
    // (?i) folds the dotted and dotless i.
    let i = rules(&[(r"(?i:api[A-Za-z]+)", "X")]);
    assert_eq!(i.redact("ap\u{131}k\u{130}y!"), "X!");
    assert_eq!(rules(&[(r"end\Z", "X")]).redact("end\n"), "end\n");
    assert_eq!(rules(&[(r"(?m)^a$", "X")]).redact("a\nb\na"), "X\nb\nX");
    assert_eq!(rules(&[("[]$^]", "X")]).redact("]$^a"), "XXXa");
}

#[test]
fn structure_redacts_strings_and_keeps_scalars() {
    let input = json!({"a": ["S3cret1", {"b": "x S3cret2"}, 1.5, true, null, 7]});
    let got = structure(&input, false, None);
    let want = json!({"a": ["[REDACTED]", {"b": "x [REDACTED]"}, 1.5, true, null, 7]});
    assert_eq!(got, want);
    assert_eq!(input["a"][0], "S3cret1");
}

#[test]
fn structure_depth_cap_boundary() {
    for list in [false, true] {
        let inside = structure(&nest(REDACT_MAX_DEPTH, "S3cretLeaf", list), false, None);
        assert_eq!(innermost(&inside), (REDACT_MAX_DEPTH, &json!("[REDACTED]")));
        let past = structure(&nest(REDACT_MAX_DEPTH + 1, "S3cretLeaf", list), false, None);
        assert_eq!(
            innermost(&past),
            (REDACT_MAX_DEPTH, &json!(DEPTH_LIMIT_MARKER))
        );
    }
    assert_eq!(
        structure(&json!({"a": {"b": "x"}}), false, Some(1)),
        json!({"a": DEPTH_LIMIT_MARKER})
    );
    assert_eq!(
        structure(&json!({"a": {"b": "S3cret"}}), false, Some(2)),
        json!({"a": {"b": "[REDACTED]"}})
    );
    assert_eq!(
        structure(&json!(["x"]), false, Some(0)),
        json!(DEPTH_LIMIT_MARKER)
    );
    assert_eq!(
        structure(&json!("S3cret"), false, Some(0)),
        json!("[REDACTED]")
    );
    let deep = structure(&nest(2_000, "S3cretLeaf", false), true, None);
    assert_eq!(innermost(&deep).1, DEPTH_LIMIT_MARKER);
}

#[test]
fn structure_key_aware() {
    let frame = json!({
        "type": "resume",
        "token": "abc",
        "wrap": [{"resume_token": "x", "password": null, "keep": "S3cret", "secret": {"a": 1}}],
    });
    let off = json!({
        "type": "resume",
        "token": "abc",
        "wrap": [{"resume_token": "x", "password": null, "keep": "[REDACTED]", "secret": {"a": 1}}],
    });
    assert_eq!(structure(&frame, false, None), off);
    let m = SENSITIVE_KEY_MARKER;
    let on = json!({
        "type": "resume",
        "token": m,
        "wrap": [{"resume_token": m, "password": null, "keep": "[REDACTED]", "secret": m}],
    });
    assert_eq!(structure(&frame, true, None), on);
}

#[test]
fn sensitive_keys() {
    let sensitive = "token TOKEN Resume-Token session_token password passwd passphrase \
        ssh_passphrase secret client_secret api_key api-key apikey openai_api_key Authorization \
        cookie private_key db_password accessToken clientSecret privateKey Set-Cookie \
        Proxy-Authorization credentials credential aws_secret_access_key APIKey x-api-key \
        access_key_id HTTPCookie refresh.token";
    for key in sensitive.split_whitespace().chain(["Session Token"]) {
        assert!(is_sensitive_key(key), "{key}");
    }
    let ordinary = "_ tokens token_count max_tokens secretary type tokenizer token_type \
        password_required secret_hash session_id api key keyApi privately_key TOKEN_TTL token2";
    for key in ordinary.split_whitespace().chain([""]) {
        assert!(!is_sensitive_key(key), "{key}");
    }
}

#[test]
fn segments() {
    let cases: &[(&str, &[&str])] = &[
        ("accessToken", &["access", "token"]),
        ("APIKey", &["api", "key"]),
        ("HTTPCookie", &["http", "cookie"]),
        ("RESUME_TOKEN", &["resume", "token"]),
        ("a.b c-d__e", &["a", "b", "c", "d", "e"]),
        ("token2Fa", &["token2", "fa"]),
        ("X", &["x"]),
        ("aB", &["a", "b"]),
        ("AB", &["ab"]),
        ("ABc", &["a", "bc"]),
        ("ABC", &["abc"]),
        ("aZ", &["a", "z"]),
        ("zA", &["z", "a"]),
        ("0A", &["0", "a"]),
        ("9A", &["9", "a"]),
        ("YZ", &["yz"]),
        ("@Z", &["@z"]),
        ("[Z", &["[z"]),
        ("ABa", &["a", "ba"]),
        ("ABz", &["a", "bz"]),
        ("AB{", &["ab{"]),
        ("AB`", &["ab`"]),
        ("/A", &["/a"]),
        (":A", &[":a"]),
        ("", &[]),
    ];
    for (key, want) in cases {
        assert_eq!(key_segments(key), *want, "{key}");
    }
}

#[test]
fn limits_are_enforced() {
    let long = "a".repeat(MAX_PATTERN_BYTES + 1);
    let many = vec!["a"; MAX_RULES + 1];
    assert!(matches!(
        make_redactor(&[&long]),
        Err(RedactionError::PatternTooLong)
    ));
    assert!(matches!(
        make_redactor(&many),
        Err(RedactionError::TooManyRules)
    ));
    let oversized = StreamRedactor::new(&[RedactionRule::new(long, "X")]);
    assert!(matches!(oversized, Err(RedactionError::PatternTooLong)));
    let crowd = vec![RedactionRule::new("a", "X"); MAX_RULES + 1];
    assert!(matches!(
        StreamRedactor::new(&crowd),
        Err(RedactionError::TooManyRules)
    ));
}

#[test]
fn as_many_patterns_as_allowed_and_no_more() {
    let patterns = vec!["x"; MAX_RULES];
    assert!(make_redactor(&patterns).is_ok());
    let patterns = vec!["x"; MAX_RULES + 1];
    assert!(matches!(
        make_redactor(&patterns),
        Err(RedactionError::TooManyRules)
    ));
}

/// The stand-ins are for classes alone: a pattern that names a separator finds
/// that separator, and one with characters of its own is matched as written.
#[test]
fn a_named_character_is_matched_as_itself() {
    let redactor = make_redactor(&[r"\x1d+"]).unwrap();
    assert_eq!(redactor("a\x1d\x1db\x0b"), "a[REDACTED]b\x0b");
    let redactor = make_redactor(&["\\w\u{203f}"]).unwrap();
    assert_eq!(redactor("a\u{203f}b"), "[REDACTED]b");
}

#[test]
fn the_first_match_is_found_in_the_original_text() {
    let pattern = PyPattern::new(r"b\s\w").unwrap();
    // Found through stand-ins, returned as it was.
    assert_eq!(pattern.find("ab\x1cé b c"), Some("b\x1cé"));
    assert_eq!(pattern.find("abc"), None);
}

/// Python's `(a)|(b)`: the earliest match is taken, and of two that start
/// together the rule listed first.
#[test]
fn the_earliest_match_wins_then_the_first_rule() {
    let redactor = rules(&[("b", "<b>"), ("a", "<a>")]);
    assert_eq!(redactor.redact("ab ba"), "<a><b> <b><a>");
    let redactor = rules(&[("a", "<short>"), ("ab", "<long>")]);
    assert_eq!(redactor.redact("ab"), "<short>b");
}

/// Stand-ins made for one rule are not what another is matched against.
#[test]
fn a_rule_without_classes_sees_the_original_text() {
    let redactor = rules(&[(r"\bkey", "<key>"), (r"\x1d", "<gs>")]);
    assert_eq!(redactor.redact("\x1dkey"), "<gs><key>");
}

/// Python has no nested classes: a bracket in a class is a bracket.
#[test]
fn a_bracket_in_a_class_is_literal() {
    let redactor = rules(&[("[a[^]+", "*")]);
    assert_eq!(redactor.redact("xa[^b]"), "x*b]");
    let redactor = rules(&[("[^[]+", "*"), ("[]]", "-")]);
    assert_eq!(redactor.redact("a[b"), "*[*");
}

/// Python folds the dotted and dotless i to `i`, under `(?i)` and nowhere else.
#[test]
fn only_an_ignored_case_folds_the_turkish_i() {
    for (pattern, matched, untouched) in [
        ("(?i)(i)x", "ıxİx", "yx"),
        ("(?i)[(]i", "(ı(I", "(j"),
        ("(?i)[A-Z]", "ızİ", "1"),
        ("(?i)[A-F]", "aF", "ıİz"),
        ("[A-Z]", "IQ", "iıİ"),
        ("(i)", "i", "Iı"),
        ("(?i)A-Z", "a-zA-Z", "İıx"),
        ("A-Z", "A-Z", "a-z"),
    ] {
        let redactor = rules(&[(pattern, "")]);
        assert_eq!(redactor.redact(matched), "", "{pattern}");
        assert_eq!(redactor.redact(untouched), untouched, "{pattern}");
    }
}

#[test]
fn a_pattern_may_be_as_long_as_the_limit() {
    let longest = "a".repeat(MAX_PATTERN_BYTES);
    assert!(PyPattern::new(&longest).is_ok());
    assert!(matches!(
        PyPattern::new(&format!("{longest}a")),
        Err(RedactionError::PatternTooLong)
    ));
}
