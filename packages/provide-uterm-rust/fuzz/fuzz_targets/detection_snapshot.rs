// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Arbitrary snapshot JSON through detection, buffering and input-type guessing.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::detection::{auto_detect_input_type, BufferManager, PromptDetector};
use serde_json::{json, Map, Value};

fuzz_target!(|data: &[u8]| {
    let Ok(snapshot) = serde_json::from_slice::<Map<String, Value>>(data) else {
        return;
    };
    let pattern = json!({"id": "p", "regex": "[>:?]\\s*$"});
    let patterns = pattern.as_object().cloned().into_iter().collect();
    let detector = PromptDetector::new(patterns);
    let fingerprint = detector.prompt_fingerprint(&snapshot);
    assert_eq!(fingerprint, detector.prompt_fingerprint(&snapshot));
    detector.detect_prompt_with_diagnostics(&snapshot);
    let mut buffer = BufferManager::new(2).expect("within bounds");
    buffer.add_screen(&snapshot);
    buffer.add_screen(&snapshot);
    buffer.detect_idle_state(1.0);
    if let Some(screen) = snapshot.get("screen").and_then(Value::as_str) {
        auto_detect_input_type(screen);
    }
});
