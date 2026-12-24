// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Arbitrary event text through the scanner, the masks and the streaming carry.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::annotation::{mask_secrets, PatternDetector, StreamingDetector};

fuzz_target!(|input: (u16, &str, &str)| {
    let (carry, first, second) = input;
    let detector = PatternDetector::default();
    let (_, end) = detector.scan("read", first, 0).expect("built-in templates");
    assert!(end <= first.chars().count());
    mask_secrets(first);
    let mut stream =
        StreamingDetector::new(detector, usize::from(carry)).expect("u16 is within MAX_CARRY");
    for (seq, chunk) in (0..).zip([first, second, first]) {
        stream
            .detect("send", chunk, seq)
            .expect("built-in templates");
    }
});
