// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Caller-supplied screen dimensions and pointer events.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::gui::{GraphicalSession, MemoryGraphicalSession, RgbaImage};

fuzz_target!(|data: (i64, i64, Vec<u8>, Vec<(i64, i64, u8)>)| {
    let (width, height, pixels, events) = data;
    if let Ok(image) = RgbaImage::new(width, height, Some(pixels)) {
        assert_eq!(
            image.pixels().len(),
            image.width() as usize * image.height() as usize * 4
        );
    }
    let session = MemoryGraphicalSession::new(width % 64, height % 64);
    for (x, y, mask) in events {
        assert!(session.inject_pointer(x, y, mask).is_ok());
    }
    assert!(session.screenshot().is_ok());
});
