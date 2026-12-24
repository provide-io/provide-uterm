// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::{json, Value};

use super::*;

fn canonical(value: &Value) -> String {
    dumps(value, &DumpsOptions::CANONICAL)
}

fn parsed(text: &str) -> Value {
    loads(text).unwrap()
}

#[test]
fn float_repr_matches_cpython() {
    // Expected values from the Go port's TestPyFloatRepr (captured from CPython).
    let cases: &[(f64, &str)] = &[
        (1.5, "1.5"),
        (0.1, "0.1"),
        (1e20, "1e+20"),
        (1e16, "1e+16"),
        (1e15, "1000000000000000.0"),
        (-0.0, "-0.0"),
        (0.0, "0.0"),
        (2.0, "2.0"),
        (100.0, "100.0"),
        (1e-5, "1e-05"),
        (1e-4, "0.0001"),
        (1.5e16, "1.5e+16"),
        (1e100, "1e+100"),
        (1e-10, "1e-10"),
        (123_456_789.0, "123456789.0"),
        (9_999_999_999_999_998.0, "9999999999999998.0"),
        (-1.5, "-1.5"),
        (1e-300, "1e-300"),
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "-Infinity"),
    ];
    for (value, want) in cases {
        assert_eq!(json_float(*value), *want);
    }
    assert_eq!(float_repr(f64::NAN), "nan");
    assert_eq!(float_repr(f64::INFINITY), "inf");
    assert_eq!(float_repr(f64::NEG_INFINITY), "-inf");
}

#[test]
fn scalars() {
    let cases: &[(&str, &str)] = &[
        ("null", "null"),
        ("true", "true"),
        ("false", "false"),
        ("\"hi\"", "\"hi\""),
        ("42", "42"),
        ("-7", "-7"),
        ("2.5", "2.5"),
        ("-9007199254740993", "-9007199254740993"),
        (
            "123456789012345678901234567890",
            "123456789012345678901234567890",
        ),
        ("1e20", "1e+20"),
        ("1E16", "1e+16"),
        ("1", "1"),
        ("1.0", "1.0"),
        // json.dumps(json.loads(x)) under CPython:
        ("-0", "0"),
        ("-0.0", "-0.0"),
        ("1e400", "Infinity"),
    ];
    for (text, want) in cases {
        assert_eq!(canonical(&parsed(text)), *want, "input {text}");
    }
}

#[test]
fn string_escaping() {
    let cases: &[(&str, &str)] = &[
        ("é", "\"\\u00e9\""),
        ("→", "\"\\u2192\""),
        ("\u{1F600}", "\"\\ud83d\\ude00\""),
        ("\u{1D11E}", "\"\\ud834\\udd1e\""),
        ("\u{7f}", "\"\\u007f\""),
        ("\0", "\"\\u0000\""),
        ("\u{1f}", "\"\\u001f\""),
        ("a<b>&", "\"a<b>&\""),
        ("\n\t\r\u{8}\u{c}", "\"\\n\\t\\r\\b\\f\""),
        ("a\"b\\c", "\"a\\\"b\\\\c\""),
        ("/", "\"/\""),
        ("ascii ~", "\"ascii ~\""),
    ];
    for (text, want) in cases {
        assert_eq!(canonical(&json!(text)), *want);
    }
    // ensure_ascii=False leaves DEL, U+2028 and non-ASCII bare.
    assert_eq!(
        dumps(&json!("é\u{7f}\u{2028}\u{1}"), &DumpsOptions::WIRE),
        "\"é\u{7f}\u{2028}\\u0001\""
    );
}

#[test]
fn containers_and_options() {
    let cases = [
        (json!({}), "{}"),
        (json!([]), "[]"),
        (json!({"b": 1, "a": 2}), "{\"a\":2,\"b\":1}"),
        (
            json!({"z": 1, "a": 2, "é": 3, "A": 4}),
            "{\"A\":4,\"a\":2,\"z\":1,\"\\u00e9\":3}",
        ),
        (json!([1, "s", true, null, 2.5]), "[1,\"s\",true,null,2.5]"),
        (
            json!({"nested": {"x": [1, 2]}}),
            "{\"nested\":{\"x\":[1,2]}}",
        ),
    ];
    for (value, want) in cases {
        assert_eq!(canonical(&value), want);
    }
    let value = json!({"b": [1, 2], "a": "é"});
    assert_eq!(
        dumps(&value, &DumpsOptions::default()),
        "{\"b\": [1, 2], \"a\": \"\\u00e9\"}"
    );
    assert_eq!(
        dumps_map(value.as_object().unwrap(), &DumpsOptions::COMPACT),
        "{\"b\":[1,2],\"a\":\"\\u00e9\"}"
    );
}

#[test]
fn loads_replaces_lone_surrogates_only() {
    let cases: &[(&str, &str)] = &[
        (r#""\ud800""#, "\u{fffd}"),
        (r#""\udc00x""#, "\u{fffd}x"),
        (r#""\ud800\ud83d\ude00""#, "\u{fffd}\u{1F600}"),
        (r#""\uD83D\uDE00""#, "\u{1F600}"),
        // An escaped backslash followed by literal text, not an escape.
        (r#""\\ud800""#, "\\ud800"),
        (r#""\ud800\n""#, "\u{fffd}\n"),
    ];
    for (text, want) in cases {
        assert_eq!(parsed(text), json!(want), "input {text}");
    }
    for bad in [r#""\ud8"#, r#""\ud800\"#, r#""\ud800\é""#, "{} x", "NaN"] {
        assert!(loads(bad).is_err(), "input {bad}");
    }
}

#[test]
fn string_repr() {
    // Expected values follow CPython repr().
    assert_eq!(str_repr("gui"), "'gui'");
    assert_eq!(str_repr("it's"), "\"it's\"");
    assert_eq!(str_repr("a'b\"c"), "'a\\'b\"c'");
    assert_eq!(
        str_repr("\\\n\r\t\u{1b}\u{7f}\u{85}é"),
        "'\\\\\\n\\r\\t\\x1b\\x7f\\x85é'"
    );
}

#[test]
fn single_argument_round() {
    for (value, want) in [
        (0.5, 0.0),
        (1.5, 2.0),
        (2.5, 2.0),
        (-1.5, -2.0),
        (2.6, 3.0),
        (2.4, 2.0),
    ] {
        assert_eq!(round(value), want);
    }
    assert!(round(-0.4).is_sign_positive());
}
