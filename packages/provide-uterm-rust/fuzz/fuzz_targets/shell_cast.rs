// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Untrusted asciicast text through the parser: no panic, the frame count stays
//! within its limit, and only recorded output is played.
//!
//! The first byte is the speed, the rest the lines after a valid header; or,
//! if it is zero, the whole file.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::shell::{parse_cast, CLEAR_SCREEN, MAX_CAST_FRAMES};

fuzz_target!(|data: &[u8]| {
    let [fps, text @ ..] = data else {
        return;
    };
    let text = String::from_utf8_lossy(text);
    let result = if *fps == 0 {
        parse_cast(&text, 15.0)
    } else {
        parse_cast(&format!("{{\"version\":2}}\n{text}"), f64::from(*fps) / 8.0)
    };
    if let Ok(frames) = result {
        assert!(frames.len() <= MAX_CAST_FRAMES as usize + 1);
        assert_eq!(frames[0], CLEAR_SCREEN);
        assert!(frames.iter().skip(1).any(|frame| !frame.is_empty()));
    }
});
