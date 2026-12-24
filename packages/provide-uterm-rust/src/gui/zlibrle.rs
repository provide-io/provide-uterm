// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! zlib-compatible deflate with the run-length strategy.
//!
//! A port of the parts of zlib 1.3 that `CPython`'s
//! `compressobj(9, DEFLATED, 15, 8, Z_RLE)` reaches: `deflate_rle` here and
//! the trees in `trees.rs`. No crate exposes this stream. Byte identity
//! depends on the heap tie-break on depth, the bit-length overflow
//! redistribution, ties between static and dynamic trees going to static, and
//! blocks flushing at 16383 symbols.

use super::trees::Deflator;

pub(super) const MIN_MATCH: usize = 3;
pub(super) const MAX_MATCH: usize = 258;

/// Emits low-order bits first, as deflate requires.
#[derive(Debug, Default)]
pub(super) struct BitWriter {
    pub(super) out: Vec<u8>,
    bits: u32,
    count: u32,
}

impl BitWriter {
    /// A writer whose output already holds `header`.
    pub(super) fn with_header(header: &[u8]) -> Self {
        Self {
            out: header.to_vec(),
            ..Self::default()
        }
    }

    pub(super) fn send_bits(&mut self, value: u32, length: u32) {
        self.bits |= value << self.count;
        self.count += length;
        while self.count >= 8 {
            self.out.push(self.bits.to_le_bytes()[0]);
            self.bits >>= 8;
            self.count -= 8;
        }
    }

    /// Flush a partial byte, padding to a byte boundary.
    pub(super) fn align(&mut self) {
        if self.count > 0 {
            self.out.push(self.bits.to_le_bytes()[0]);
        }
        self.bits = 0;
        self.count = 0;
    }
}

/// The complete zlib stream: header `78 01`, deflate blocks, adler32.
pub(super) fn zlib_compress_rle(raw: &[u8]) -> Vec<u8> {
    let mut deflator = Deflator::new(BitWriter::with_header(&[0x78, 0x01]));
    let mut block_start = 0;
    let mut i = 0;
    while i < raw.len() {
        // A match is a run of the preceding byte, so the distance is always 1.
        let run = if i > 0 {
            let previous = raw[i - 1];
            raw[i..]
                .iter()
                .take(MAX_MATCH)
                .take_while(|&&b| b == previous)
                .count()
        } else {
            0
        };
        let full = if run >= MIN_MATCH {
            i += run;
            deflator.tally(1, run - MIN_MATCH)
        } else {
            i += 1;
            deflator.tally(0, usize::from(raw[i - 1]))
        };
        if full {
            deflator.flush_block(&raw[block_start..i], false);
            block_start = i;
        }
    }
    deflator.flush_block(&raw[block_start..], true);

    let mut out = deflator.into_output();
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

pub(super) fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), &c| {
        let a = (a + u32::from(c)) % MOD;
        (a, (b + a) % MOD)
    });
    (b << 16) | a
}
