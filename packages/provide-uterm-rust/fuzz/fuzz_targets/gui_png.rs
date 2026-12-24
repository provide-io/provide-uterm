// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A remote framebuffer of arbitrary claimed size, encoded and read back.
#![no_main]

use std::io::Read;

use libfuzzer_sys::fuzz_target;
use provide_uterm::gui::encode_rgba;

fuzz_target!(|data: &[u8]| {
    let Some((&[w0, w1, h0, h1], pixels)) = data.split_first_chunk::<4>() else {
        return;
    };
    let width = i64::from(i16::from_le_bytes([w0, w1]));
    let height = i64::from(i16::from_le_bytes([h0, h1]));
    let Ok(png) = encode_rgba(width, height, pixels) else {
        return;
    };
    // Signature, IHDR chunk, then the IDAT header and stream.
    let length = u32::from_be_bytes([png[33], png[34], png[35], png[36]]) as usize;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&png[41..41 + length])
        .read_to_end(&mut raw)
        .expect("the stream inflates");
    let row = width as usize * 4;
    let back: Vec<u8> = raw
        .chunks_exact(row + 1)
        .flat_map(|r| &r[1..])
        .copied()
        .collect();
    assert_eq!(back, pixels[..row * height as usize]);
});
