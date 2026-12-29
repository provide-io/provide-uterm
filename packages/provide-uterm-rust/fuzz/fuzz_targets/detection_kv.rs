// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Arbitrary `kv_extract` configs over arbitrary screens.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::detection::extract_kv;
use serde_json::Value;

fuzz_target!(|input: (&str, &str)| {
    let (config, screen) = input;
    if let Ok(config) = serde_json::from_str::<Value>(config) {
        if let Some(fields) = extract_kv(screen, &config) {
            assert!(fields.contains_key("_validation"));
        }
    }
});
