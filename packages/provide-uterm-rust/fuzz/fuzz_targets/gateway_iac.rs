// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a telnet client sends: splitting it changes nothing, the answers are
//! telnet and nothing else, and no byte of input is invented.
//!
//! The first byte is the size of the reads.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::gateway::{strip_iac, IacNegotiator};

fuzz_target!(|data: &[u8]| {
    let [size, stream @ ..] = data else {
        return;
    };
    let mut whole = IacNegotiator::new();
    whole.start_bytes();
    let want = whole.feed(stream);
    let mut split = IacNegotiator::new();
    split.start_bytes();
    let (mut reply, mut cleaned) = (Vec::new(), Vec::new());
    for chunk in stream.chunks(usize::from(*size).max(1)) {
        let out = split.feed(chunk);
        reply.extend(out.reply);
        cleaned.extend(out.cleaned);
    }
    assert_eq!(reply, want.reply);
    assert_eq!(cleaned, want.cleaned);
    assert_eq!(split.term(), whole.term());
    assert_eq!(split.env(), whole.env());
    assert_eq!(split.derived_colormode(), whole.derived_colormode());
    assert_eq!(strip_iac(stream), cleaned);
    assert!(strip_iac(&reply).is_empty());
    assert!(cleaned.len() <= stream.len());
});
