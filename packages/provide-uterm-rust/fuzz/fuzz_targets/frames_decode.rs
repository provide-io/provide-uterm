// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Frame decoding: no panic on any bytes, and an accepted frame re-encodes
//! to a fixed point.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::frames::{decode_frame, encode_frame};

fuzz_target!(|data: &[u8]| {
    let Ok(frame) = decode_frame(data) else {
        return;
    };
    let _ = format!("{frame:?}");
    let encoded = encode_frame(frame.as_frame()).unwrap();
    let again = decode_frame(encoded.as_bytes()).unwrap();
    assert_eq!(encode_frame(again.as_frame()).unwrap(), encoded);
});
