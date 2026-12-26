// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Untrusted image bytes through the decoders to ANSI frames: no panic, and
//! the output stays within its limits.
//!
//! The first three bytes are the size and the color mode, the rest the image.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::render::{
    image_to_ansi_frames, ColorMode, MAX_IMAGE_FRAMES, MAX_IMAGE_OUTPUT_CHARS,
};

fuzz_target!(|data: &[u8]| {
    let [cols, rows, mode, image @ ..] = data else {
        return;
    };
    let mode = ColorMode::ALL[usize::from(mode % 3)];
    let (cols, rows) = (i64::from(cols % 40), i64::from(rows % 20));
    let Ok(got) = image_to_ansi_frames(image, cols, rows, mode) else {
        return;
    };
    assert!((1..=MAX_IMAGE_FRAMES).contains(&got.frames.len()));
    assert!(got.fps.is_finite() && got.fps >= 0.0);
    let total: usize = got.frames.iter().map(|frame| frame.chars().count()).sum();
    assert!(total <= MAX_IMAGE_OUTPUT_CHARS);
    let blocks = usize::try_from(cols * rows).unwrap();
    for frame in &got.frames {
        assert_eq!(frame.matches('\u{2584}').count(), blocks);
    }
});
