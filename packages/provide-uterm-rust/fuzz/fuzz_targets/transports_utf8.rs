// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The streaming UTF-8 decoder: whatever the bytes and wherever they are cut,
//! it yields what decoding them whole does.
//!
//! The first byte is the chunk size; the rest is the stream.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::transports::Utf8Decoder;

fuzz_target!(|data: &[u8]| {
    let Some((size, stream)) = data.split_first() else {
        return;
    };
    let mut decoder = Utf8Decoder::default();
    let mut text = String::new();
    for chunk in stream.chunks(usize::from(*size).max(1)) {
        text.push_str(&decoder.decode(chunk));
    }
    text.push_str(&decoder.finish());
    assert_eq!(text, String::from_utf8_lossy(stream));
});
