// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A JSON frame through structural redaction: no panic, and redacting twice
//! changes nothing more.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::redaction::{redact_structure, StructureOptions};
use serde_json::Value;

fuzz_target!(|input: (bool, u8, &[u8])| {
    let (key_aware, depth, json) = input;
    let Ok(value) = serde_json::from_slice::<Value>(json) else {
        return;
    };
    let options = StructureOptions {
        key_aware,
        max_depth: Some(usize::from(depth)),
    };
    // Identity, so the markers the first pass inserts are left as they are.
    let mask = str::to_owned;
    let once = redact_structure(&value, &mask, options);
    assert_eq!(redact_structure(&once, &mask, options), once);
});
