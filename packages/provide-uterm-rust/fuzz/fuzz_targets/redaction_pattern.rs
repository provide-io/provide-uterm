// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An arbitrary Python-dialect pattern (operator rule or expect pattern)
//! against arbitrary text: compiling and matching never panic.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::redaction::PyPattern;

fuzz_target!(|input: (&str, &str)| {
    let (pattern, text) = input;
    let Ok(pattern) = PyPattern::new(pattern) else {
        return;
    };
    let _ = pattern.find(text);
    let _ = pattern.replace_all(text, "[REDACTED]");
});
