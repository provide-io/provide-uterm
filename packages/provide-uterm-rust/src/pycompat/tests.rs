// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;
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

/// `repr()` recorded from `CPython` 3: of two equally short candidates it takes
/// the nearest, ties to even.
#[test]
fn float_repr_takes_the_nearest_shortest() {
    let tie: f64 = "-1113178120592002.25".parse().unwrap();
    assert_eq!(float_repr(tie), "-1113178120592002.2");
    assert_eq!(float_repr(5e-324), "5e-324");
    assert_eq!(
        float_repr(1.234_567_890_123_456_8e22),
        "1.2345678901234568e+22"
    );
}

#[test]
fn bounded_dumps() {
    let limits = |max_depth, max_bytes| DumpsLimits {
        max_depth,
        max_bytes,
    };
    let bounded = |v: &Value, l| dumps_bounded(v, &DumpsOptions::CANONICAL, l);
    let nested = json!([{"a": [1]}]);
    let text = r#"[{"a":[1]}]"#;
    assert_eq!(bounded(&nested, limits(3, 11)).as_deref(), Some(text));
    assert_eq!(bounded(&nested, limits(2, 11)), None);
    assert_eq!(bounded(&nested, limits(3, 10)), None);
    assert_eq!(bounded(&json!(1), limits(0, 1)).as_deref(), Some("1"));
    let map = nested[0].as_object().unwrap();
    let map_bounded = |l| dumps_map_bounded(map, &DumpsOptions::CANONICAL, l);
    assert_eq!(map_bounded(limits(2, 9)).as_deref(), Some(r#"{"a":[1]}"#));
    assert_eq!(map_bounded(limits(1, 9)), None);
    assert_eq!(map_bounded(limits(2, 8)), None);
    assert_eq!(bounded(&json!("abcdef"), limits(1, 5)), None);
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
        assert_eq!(round(value).to_bits(), f64::to_bits(want));
    }
    assert!(round(-0.4).is_sign_positive());
}

#[test]
fn huge_precision_is_harmless() {
    assert_eq!(round_to(0.1, usize::MAX).to_bits(), 0.1f64.to_bits());
}

const ALL_OPTIONS: [DumpsOptions; 4] = [
    DumpsOptions::PYTHON_DEFAULT,
    DumpsOptions::COMPACT,
    DumpsOptions::CANONICAL,
    DumpsOptions::WIRE,
];

proptest! {
    /// Re-encoding what was decoded gives the same bytes, in every style.
    #[test]
    fn dumps_is_a_fixed_point(value in strategies::json()) {
        for options in ALL_OPTIONS {
            let encoded = dumps(&value, &options);
            let decoded = loads(&encoded).unwrap();
            prop_assert_eq!(dumps(&decoded, &options), encoded.as_str());
            prop_assert_eq!(canonical(&decoded), canonical(&value));
            prop_assert!(!options.ensure_ascii || encoded.is_ascii());
        }
    }

    #[test]
    fn float_repr_round_trips(bits in any::<u64>()) {
        let value = f64::from_bits(bits);
        prop_assume!(value.is_finite());
        let text = float_repr(value);
        prop_assert_eq!(text.parse::<f64>().unwrap().to_bits(), bits);
        prop_assert!(text.contains(['.', 'e']));
    }

    #[test]
    fn loads_never_panics(text in "\\PC*", escapes in "\"(\\\\u?[dD89abcfF0]{0,4}|é|\\\\|\")*") {
        let _ = loads(&text);
        let _ = loads(&escapes);
    }

    /// Any run of four-digit escapes is a valid string once lone surrogates
    /// are replaced.
    #[test]
    fn every_unicode_escape_run_loads(units in prop::collection::vec(any::<u16>(), 0..8)) {
        let body = units.iter().fold(String::new(), |body, u| body + &format!("\\u{u:04x}"));
        prop_assert_eq!(parsed(&format!("\"{body}\"")), json!(String::from_utf16_lossy(&units)));
    }

    #[test]
    fn round_to_is_idempotent(value in -1e9f64..1e9, ndigits in 0usize..12) {
        let once = round_to(value, ndigits);
        prop_assert_eq!(round_to(once, ndigits).to_bits(), once.to_bits());
        let step = 0.1f64.powi(i32::try_from(ndigits).unwrap());
        prop_assert!((once - value).abs() <= step * 0.5 + value.abs() * f64::EPSILON);
    }

    #[test]
    fn round_to_never_panics(bits in any::<u64>(), ndigits in any::<usize>()) {
        let _ = round_to(f64::from_bits(bits), ndigits);
    }

    #[test]
    fn str_repr_hides_control_characters(text in strategies::text()) {
        prop_assert!(!str_repr(&text).contains(|c: char| c.is_control()));
    }
}

/// The nesting is counted in the text, before anything is parsed.
#[test]
fn json_from_outside_may_nest_64_deep() {
    let nested = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
    let objects = |levels: usize| format!("{}1{}", "{\"a\":".repeat(levels), "}".repeat(levels));
    // Brackets in a text are none, whatever is escaped before them.
    let quoted = format!(r#"["\\", "{0}", "\"{0}"]"#, "[".repeat(100));
    for (text, levels) in [
        (nested(64), 64),
        (objects(64), 64),
        (format!("[{},{}]", nested(3), nested(63)), 64),
        (quoted, 1),
        ("1".to_owned(), 0),
    ] {
        assert_eq!(nesting(text.as_bytes()), levels);
        assert!(loads(&text).is_ok(), "{text}");
        assert!(loads_strict(text.as_bytes()).is_ok(), "{text}");
    }
    for levels in [65, 5_000, 200_000] {
        for text in [nested(levels), objects(levels), "[".repeat(levels)] {
            assert_eq!(nesting(text.as_bytes()), levels);
            for error in [loads(&text).err(), loads_strict(text.as_bytes()).err()] {
                assert_eq!(error.unwrap().to_string(), "nested too deep");
            }
        }
    }
    assert!(loads_deep(&nested(PARSER_MAX_NESTING)).is_ok());
    assert!(loads_deep(&nested(PARSER_MAX_NESTING + 1)).is_err());
}

#[test]
fn nesting_is_counted_as_the_reference_counts_it() {
    let corpus = super::nestingcorpus::corpus();
    assert_eq!(corpus["limits"]["other"], json!(super::MAX_NESTING));
    let texts = corpus["texts"].as_array().unwrap();
    assert_eq!(texts.len(), 35);
    for row in texts {
        let (name, text) = (&row["name"], row["text"].as_str().unwrap());
        let limit = usize::try_from(row["limit"].as_u64().unwrap()).unwrap();
        assert_eq!(
            json!(nesting(text.as_bytes()) <= limit),
            row["ok"],
            "{name}"
        );
        if limit == super::MAX_NESTING {
            let read = row["ok"] == true && row["valid"] == true;
            assert_eq!(loads(text).is_ok(), read, "{name}");
        }
    }
}
