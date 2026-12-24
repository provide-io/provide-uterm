// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` corpus `colors_golden.json`.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use provide_uterm::colors::*;
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/colors_golden.json"
);

fn load() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).expect(GOLDEN)).expect(GOLDEN)
}

fn text(v: &Value) -> &str {
    v.as_str().expect("string")
}

fn records<'a>(doc: &'a Value, section: &str) -> &'a [Value] {
    let records = doc[section].as_array().expect(section);
    assert!(!records.is_empty(), "{section} is empty");
    records
}

/// Python's `str.encode("latin-1", errors="replace")`.
fn latin1(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

#[test]
fn rgb_records() {
    let g = load();
    for r in records(&g, "rgb") {
        let [red, green, blue] = ["r", "g", "b"].map(|k| r[k].as_i64().expect(k));
        assert_eq!(r["to256"], rgb_to_256(red, green, blue), "{r}");
        assert_eq!(r["to16"], rgb_to_16_index(red, green, blue), "{r}");
    }
}

#[test]
fn sgr_records() {
    let g = load();
    for r in records(&g, "sgr") {
        let params = text(&r["params"]);
        assert_eq!(
            rewrite_params(params, ColorMode::Mode256),
            text(&r["mode256"])
        );
        assert_eq!(
            rewrite_params(params, ColorMode::Mode16),
            text(&r["mode16"])
        );
    }
}

#[test]
fn text_records() {
    let g = load();
    for r in records(&g, "text") {
        let input = text(&r["text"]);
        assert_eq!(downgrade_to_256(input), text(&r["to256"]));
        assert_eq!(downgrade_to_16(input), text(&r["to16"]));
        assert_eq!(
            apply_color_mode(input, ColorMode::Passthrough),
            text(&r["passthrough"])
        );
        let raw = latin1(input);
        for (mode, key) in [
            (ColorMode::Mode256, "bytes256"),
            (ColorMode::Mode16, "bytes16"),
        ] {
            let got = apply_color_mode_bytes(&raw, mode);
            assert_eq!(hex::encode(&got), text(&r[key]), "{input:?}");
        }
    }
}
