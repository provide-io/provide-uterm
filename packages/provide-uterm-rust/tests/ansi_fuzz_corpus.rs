// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the pure-string families of the shared differential fuzz corpus
//! `conformance/fuzz/ansi_emulator_fuzz.json` (recorded from `CPython`).
//!
//! The `emulator` and `regressions` families drive a terminal emulator, which
//! is another module's surface, and are not replayed here.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use base64::Engine as _;
use provide_uterm::ansi::{normalize_colors, upgrade_to_256, upgrade_to_truecolor};
use serde_json::Value;

const CORPUS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../conformance/fuzz/ansi_emulator_fuzz.json"
);

fn decode(v: &Value) -> String {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(v.as_str().expect("string"))
        .expect("base64");
    String::from_utf8(bytes).expect("utf-8")
}

type Family = (&'static str, fn(&str) -> String);

#[test]
fn pure_string_families() {
    let raw = std::fs::read_to_string(CORPUS).expect(CORPUS);
    let corpus: Value = serde_json::from_str(&raw).expect(CORPUS);
    assert_eq!(corpus["schema"], "provide-uterm/ansi-emulator-fuzz/1");
    let families: [Family; 3] = [
        ("normalize", normalize_colors),
        ("upgrade_256", |t| upgrade_to_256(t, None)),
        ("upgrade_truecolor", |t| upgrade_to_truecolor(t, None)),
    ];
    for (family, transform) in families {
        let cases = corpus[family].as_array().expect(family);
        assert_eq!(corpus["counts"][family], cases.len(), "{family}");
        let diverged: Vec<&str> = cases
            .iter()
            .filter(|c| transform(&decode(&c["in_b64"])) != decode(&c["out_b64"]))
            .map(|c| c["id"].as_str().expect("id"))
            .collect();
        assert!(diverged.is_empty(), "{family} diverged: {diverged:?}");
    }
}
