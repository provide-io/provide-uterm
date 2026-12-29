// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The extractors with default and arbitrary custom patterns.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::screen::*;

fuzz_target!(|input: (&str, &str)| {
    let (pattern, screen) = input;
    let _ = extract_menu_options(screen, None);
    let _ = extract_numbered_list(screen, None);
    let _ = extract_menu_options(screen, Some(pattern));
    let _ = extract_numbered_list(screen, Some(pattern));
    let _ = extract_key_value_pairs(screen, &[("field", pattern)]);
});
