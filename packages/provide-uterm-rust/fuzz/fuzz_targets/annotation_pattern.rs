// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Caller-supplied rule patterns and description templates.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::annotation::{compile_pattern, event_types, DetectionRule, PatternDetector};

fuzz_target!(|input: (&str, &str, &str)| {
    let (pattern, template, text) = input;
    let Ok(pattern) = compile_pattern(pattern) else {
        return;
    };
    let rule = DetectionRule {
        rule_id: "r".into(),
        label: "l".into(),
        pattern,
        severity: "info".into(),
        description_template: template.into(),
        event_types: event_types(&["read"]),
        category: "c".into(),
    };
    let _ = PatternDetector::new(vec![rule]).detect("read", text, 0);
});
