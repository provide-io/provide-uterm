// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of how deep JSON from outside may nest, for the
//! tests of the places that take it.

use serde_json::Value;

/// The corpus.
pub(crate) fn corpus() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/jsonnesting_golden.json"
    );
    super::loads(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// What `door` is given, and what it makes of it: of each depth, and of a list
/// that is not closed.
pub(crate) fn door(door: &str) -> Vec<(String, Value)> {
    let mut asked = Vec::new();
    for row in corpus()["doors"].as_array().unwrap() {
        if row["door"] != door {
            continue;
        }
        let lists = usize::try_from(row["lists"].as_u64().unwrap()).unwrap();
        let within = |lists: &str| {
            let end = |name: &str| row[name].as_str().unwrap();
            [end("before"), lists, end("after")].concat()
        };
        let nested = "[".repeat(lists) + &"]".repeat(lists);
        asked.push((within(&nested), row["result"].clone()));
        asked.push((within("["), row["malformed"].clone()));
    }
    assert_eq!(asked.len(), 6, "{door}");
    asked
}
