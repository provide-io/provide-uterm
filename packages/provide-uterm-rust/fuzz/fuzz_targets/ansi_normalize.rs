// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The color token dialects on arbitrary text.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::ansi::normalize_colors;

fuzz_target!(|text: &str| {
    let _ = normalize_colors(text);
});
