// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Truecolor downgrade of arbitrary bytes, which must be idempotent.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::colors::{apply_color_mode_bytes, ColorMode};

fuzz_target!(|data: &[u8]| {
    for mode in [ColorMode::Mode256, ColorMode::Mode16] {
        let once = apply_color_mode_bytes(data, mode);
        assert_eq!(apply_color_mode_bytes(&once, mode), once);
    }
});
