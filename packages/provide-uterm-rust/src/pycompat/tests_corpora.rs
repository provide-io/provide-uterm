// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The shared corpora of Python's own texts and digits.

use serde_json::{json, Value};

use super::{float_repr, int_text, str_repr, str_value};

const VALUES: &str = include_str!("../../../provide-uterm-ts/testdata/pystrvalue_golden.json");
const DIGITS: &str = include_str!("../../../provide-uterm-ts/testdata/pystr_golden.json");

#[test]
fn values_read_as_python_writes_them() {
    let corpus: Value = serde_json::from_str(VALUES).unwrap();
    let values = corpus["values"].as_array().unwrap();
    assert_eq!(values.len(), 34);
    for row in values {
        // JSON has no such numbers; the corpus names them.
        let named = row["value"]
            .as_str()
            .and_then(|name| name.strip_prefix('<'));
        let text = match named.and_then(|name| name.strip_suffix('>')) {
            Some(name) => float_repr(name.parse().unwrap()),
            None => str_value(&row["value"]),
        };
        assert_eq!(text, row["text"], "{}", row["name"]);
    }
    let reprs = corpus["reprs"].as_array().unwrap();
    assert_eq!(reprs.len(), 20);
    for row in reprs {
        assert_eq!(
            str_repr(row["text"].as_str().unwrap()),
            row["repr"],
            "{}",
            row["name"]
        );
    }
    for (name, text) in corpus["special"].as_object().unwrap() {
        assert_eq!(json!(float_repr(name.parse().unwrap())), *text);
    }
}

/// Of its digits the decimal ones, which `int()` reads. What else `isdigit()`
/// takes, such as `²`, `int()` refuses, and nothing here asks for it: where the
/// reference does, there are ASCII digits only. (Digits newer than the corpus's
/// Unicode are read as well.)
#[test]
fn digits_of_every_script_are_read() {
    let corpus: Value = serde_json::from_str(DIGITS).unwrap();
    let ranges = |key: &str| {
        let ranges = corpus[key].as_array().unwrap().clone();
        ranges.into_iter().flat_map(|range| {
            let [first, last] =
                [0, 1].map(|end| u32::try_from(range[end].as_u64().unwrap()).unwrap());
            (first..=last).map(|code| char::from_u32(code).unwrap())
        })
    };
    let mut count = 0;
    for (at, c) in ranges("decimal_ranges").enumerate() {
        // They come in runs of ten.
        let digit = (at % 10).to_string();
        assert_eq!(
            int_text(&format!("-1{c}")),
            Some(format!("-1{digit}")),
            "{c:?}"
        );
        count += 1;
    }
    assert_eq!(corpus["decimal_count"], count);
    let mut count = 0;
    for c in ranges("digit_not_decimal_ranges") {
        assert_eq!(int_text(&c.to_string()), None, "{c:?}");
        count += 1;
    }
    assert_eq!(corpus["digit_not_decimal_count"], count);
}
