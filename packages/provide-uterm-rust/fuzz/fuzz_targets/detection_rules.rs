// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Arbitrary `rules.json` bytes, then every consumer of an accepted ruleset.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::detection::{check_ruleset_re2, DetectionEngine, FlowEngine, RuleSet};
use serde_json::json;

fuzz_target!(|input: (&str, &str)| {
    let (data, screen) = input;
    let Ok(rules) = RuleSet::from_json(data.as_bytes()) else {
        return;
    };
    // Compiling thousands of patterns is bounded but too slow to fuzz.
    if rules.prompts.len() > 16 {
        return;
    }
    let diagnostics = check_ruleset_re2(&rules);
    assert!(diagnostics.iter().all(|message| !message.is_empty()));
    let mut flows = FlowEngine::new(&rules);
    for flow in rules.flows.iter().take(8) {
        let _ = flows.advance(&flow.id, screen, None);
    }
    if let Ok(mut engine) = DetectionEngine::new(rules) {
        let snapshot = json!({"screen": screen, "screen_hash": "h"});
        if let Some(snapshot) = snapshot.as_object() {
            engine.process_screen(snapshot);
        }
    }
});
