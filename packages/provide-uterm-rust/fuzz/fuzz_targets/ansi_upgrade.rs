// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The 256-color and truecolor upgrades, which must be idempotent.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::ansi::{upgrade_to_256, upgrade_to_truecolor};

fuzz_target!(|input: ([u8; 16], &str)| {
    let (palette, text) = input;
    let once = upgrade_to_256(text, Some(&palette));
    assert_eq!(upgrade_to_256(&once, Some(&palette)), once);
    let once = upgrade_to_truecolor(text, Some(&palette));
    assert_eq!(upgrade_to_truecolor(&once, Some(&palette)), once);
});
