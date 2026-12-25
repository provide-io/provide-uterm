// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` sanitizer corpus committed by the `TypeScript` port.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use provide_uterm::sanitizer::{prepare_keystrokes, sanitize_keystrokes, unescape_keys};
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/sanitizer_golden.json"
);

fn text<'a>(case: &'a Value, key: &str) -> &'a str {
    case[key].as_str().expect("string field")
}

fn max_bytes(case: &Value) -> usize {
    usize::try_from(case["max_bytes"].as_u64().expect("max_bytes")).expect("usize")
}

#[test]
fn replays_python_corpus() {
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap();
    let list = |key: &str| doc[key].as_array().expect("case list").clone();
    let (unescape, sanitize, prepare) = (list("unescape"), list("sanitize"), list("prepare"));
    assert_eq!(
        (unescape.len(), sanitize.len(), prepare.len()),
        (39, 19, 10)
    );
    for case in &unescape {
        assert_eq!(
            unescape_keys(text(case, "raw")),
            text(case, "out"),
            "{case}"
        );
    }
    for case in &sanitize {
        let got = sanitize_keystrokes(text(case, "keys"), max_bytes(case));
        assert_eq!(got, text(case, "out"), "{case}");
    }
    for case in &prepare {
        let got = prepare_keystrokes(text(case, "raw"), max_bytes(case));
        assert_eq!(got, text(case, "out"), "{case}");
    }
}
