// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` redaction corpora: `make_redactor` and `StreamRedactor`
//! from the `TypeScript` port, and the default-rule parity cases from Go `hub`.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use provide_uterm::redaction::{
    default_rules, make_redactor, redact_text, RedactionRule, StreamRedactor,
};
use serde_json::Value;

const MAKE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/redaction_golden.json"
);
const STREAM: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/stream_redaction_golden.json"
);
const PARITY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/hub/testdata/redaction_parity.json"
);

fn load(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn list(value: &Value) -> &[Value] {
    value.as_array().expect("array")
}

fn rules(value: &Value) -> Vec<RedactionRule> {
    list(value)
        .iter()
        .map(|r| RedactionRule::new(text(&r["pattern"]), text(&r["replacement"])))
        .collect()
}

#[test]
fn make_redactor_corpus() {
    let doc = load(MAKE);
    // The "dialect divergences" are where the reference and ECMAScript differ;
    // this port follows the reference.
    let (cases, divergences) = (list(&doc["cases"]), list(&doc["dialect_divergences"]));
    assert_eq!((cases.len(), divergences.len()), (30, 3));
    for case in cases.iter().chain(divergences) {
        let patterns: Vec<&str> = list(&case["patterns"]).iter().map(text).collect();
        let redact = make_redactor(&patterns).unwrap();
        assert_eq!(redact(text(&case["text"])), text(&case["out"]), "{case}");
        if let Some(identity) = case["identity"].as_str() {
            assert_eq!(redact_text(text(&case["text"]), None), identity, "{case}");
        }
    }
}

#[test]
fn stream_redactor_corpus() {
    let doc = load(STREAM);
    assert_eq!(rules(&doc["default_rules"]), default_rules());
    let mut replayed = 0;
    for (cases, set) in [
        ("default", default_rules()),
        ("custom", rules(&doc["custom_rules"])),
        ("uniform", rules(&doc["uniform_rules"])),
        ("empty", Vec::new()),
    ] {
        let redactor = StreamRedactor::new(&set).unwrap();
        for case in list(&doc[cases]) {
            assert_eq!(
                redactor.redact(text(&case["input"])),
                text(&case["output"]),
                "{case}"
            );
            replayed += 1;
        }
    }
    assert_eq!(replayed, 25 + 3 + 2 + 1);
}

#[test]
fn default_rules_parity_corpus() {
    let doc = load(PARITY);
    let redactor = StreamRedactor::new(&default_rules()).unwrap();
    let cases = list(&doc["cases"]);
    assert_eq!(cases.len(), 14);
    for case in cases {
        assert_eq!(
            redactor.redact(text(&case["input"])),
            text(&case["full_python"]),
            "{case}"
        );
    }
}
