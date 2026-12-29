// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Arbitrary Python-syntax regexes over arbitrary screens.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::detection::{compile_py_regex, translate_py_regex, PromptDetector};
use serde_json::json;

fuzz_target!(|input: (&str, &str)| {
    let (pattern, screen) = input;
    let once = translate_py_regex(pattern);
    assert_eq!(translate_py_regex(&once), once);
    let _ = compile_py_regex(pattern, "");
    let pattern = json!({"id": "p", "regex": pattern, "negative_regex": pattern});
    let snapshot = json!({"screen": screen, "screen_hash": "h"});
    if let (Some(pattern), Some(snapshot)) = (pattern.as_object(), snapshot.as_object()) {
        let detector = PromptDetector::new(vec![pattern.clone()]);
        if let Some(found) = detector.detect_prompt(snapshot) {
            assert_eq!(found.prompt_id, "p");
        }
    }
});
