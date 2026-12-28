// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` corpus `ansi_golden.json` and the `ansi` sections of
//! the Go conformance vectors.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use provide_uterm::ansi::*;
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/ansi_golden.json"
);
const VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/conformance/testdata/vectors.json"
);
const CUSTOM: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

fn load(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect(path)).expect(path)
}

fn text(v: &Value) -> &str {
    v.as_str().expect("string")
}

/// Replays `section`, comparing `f(record[input])` with `record["out"]`.
fn replay(doc: &Value, section: &str, input: &str, f: impl Fn(&str) -> String) {
    let records = doc[section].as_array().expect(section);
    assert!(!records.is_empty(), "{section} is empty");
    for r in records {
        assert_eq!(
            f(text(&r[input])),
            text(&r["out"]),
            "{section}: {:?}",
            r[input]
        );
    }
}

#[test]
fn constants_and_palette() {
    let g = load(GOLDEN);
    let c = &g["constants"];
    assert_eq!(c["DEFAULT_PALETTE"], serde_json::json!(DEFAULT_PALETTE));
    let rgb: Vec<[u8; 3]> = DEFAULT_RGB.iter().map(|c| [c.r, c.g, c.b]).collect();
    assert_eq!(c["DEFAULT_RGB"], serde_json::json!(rgb));
    assert_eq!(text(&c["CLEAR_SCREEN"]), CLEAR_SCREEN);
    assert_eq!(text(&c["BOLD"]), BOLD);
    assert_eq!(text(&c["RESET"]), RESET);
    assert_eq!(
        c["registered_dialects"],
        serde_json::json!(registered_dialects())
    );

    let records = g["color256_to_rgb"].as_array().expect("color256_to_rgb");
    assert_eq!(records.len(), 256);
    for r in records {
        let idx = u8::try_from(r["index"].as_u64().expect("index")).expect("u8");
        let c = color256_to_rgb(idx);
        assert_eq!(r["rgb"], serde_json::json!([c.r, c.g, c.b]), "{idx}");
    }
}

#[test]
fn dialect_and_upgrade_records() {
    let g = load(GOLDEN);
    // The per-dialect handlers are private; every input of their sections is
    // also in `normalize`, so they are replayed through the full chain.
    replay(&g, "normalize", "text", normalize_colors);
    replay(&g, "upgrade_256", "text", |t| upgrade_to_256(t, None));
    replay(&g, "upgrade_truecolor", "text", |t| {
        upgrade_to_truecolor(t, None)
    });
    let custom = g["upgrade_custom_palette"].as_array().expect("custom");
    assert_ne!(custom.len(), 0);
    for r in custom {
        let t = text(&r["text"]);
        assert_eq!(upgrade_to_256(t, Some(&CUSTOM)), text(&r["to256"]), "{t:?}");
        assert_eq!(
            upgrade_to_truecolor(t, Some(&CUSTOM)),
            text(&r["truecolor"]),
            "{t:?}"
        );
    }
}

/// The corpus records where `CPython`'s Unicode `\d` differs from the other
/// ports; this port matches `CPython`.
#[test]
fn unicode_digit_records_match_cpython() {
    let g = load(GOLDEN);
    let records = g["dialect_divergences"].as_array().expect("divergences");
    assert_eq!(records.len(), 3);
    for r in records {
        // Brace and tilde dialects do not touch these inputs, and none of
        // them is changed by both the extended and the pipe handler.
        assert_eq!(
            normalize_colors(text(&r["text"])),
            text(&r["extended"]),
            "{:?}",
            r["text"]
        );
    }
}

#[test]
fn conformance_vectors() {
    let v = load(VECTORS);
    replay(&v, "normalize_colors", "in", normalize_colors);
    replay(&v, "upgrade_256", "in", |t| upgrade_to_256(t, None));
}
