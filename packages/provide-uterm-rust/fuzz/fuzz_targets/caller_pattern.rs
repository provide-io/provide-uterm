// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The patterns that callers give, over arbitrary screens.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::hub::{DEFAULT_MAX_PATTERN_LENGTH, MAX_EXPECT_REGEX_LEN};
use provide_uterm::patterns::{compile, is_at_the_end_of, Flags, PatternError};

fuzz_target!(|input: (&str, &str)| {
    let (pattern, screen) = input;
    if let Ok(watched) = compile(pattern, DEFAULT_MAX_PATTERN_LENGTH, Flags::NONE) {
        let _ = watched.is_match(screen);
    }
    match compile(
        pattern,
        MAX_EXPECT_REGEX_LEN,
        Flags::IGNORE_CASE | Flags::MULTI_LINE,
    ) {
        Ok(guard) => {
            let _ = is_at_the_end_of(&guard, screen);
        }
        // What is spelled anew is never wrong, only too big or not known.
        Err(PatternError::Invalid(why)) => assert!(!why.is_empty()),
        Err(_) => {}
    }
});
