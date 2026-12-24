// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Operator keystrokes: no panic, output bounded and stable.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::sanitizer::{prepare_keystrokes, sanitize_keystrokes};

fuzz_target!(|input: (u16, &str)| {
    let (max, raw) = (usize::from(input.0), input.1);
    let out = prepare_keystrokes(raw, max);
    assert!(out.len() <= max);
    assert_eq!(sanitize_keystrokes(&out, max), out);
});
