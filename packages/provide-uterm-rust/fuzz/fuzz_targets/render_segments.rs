// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! ANSI and dialect-token text through the segment parser: no panic, runs are
//! merged and non-empty, and no text is made up.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::render::{ansi_to_segments, tokens_to_segments, SEGMENT_COLOR_NAMES};

fuzz_target!(|text: &str| {
    for segments in [ansi_to_segments(text), tokens_to_segments(text)] {
        assert!(segments.iter().all(|s| !s.text.is_empty()));
        assert!(segments
            .iter()
            .filter_map(|s| s.color)
            .all(|c| SEGMENT_COLOR_NAMES.contains(&c)));
        assert!(segments
            .windows(2)
            .all(|w| (w[0].color, w[0].bold) != (w[1].color, w[1].bold)));
    }
    let kept: usize = ansi_to_segments(text).iter().map(|s| s.text.len()).sum();
    assert!(kept <= text.len());
});
