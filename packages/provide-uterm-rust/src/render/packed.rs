// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the files of pictures have in common: numbers of two and four bytes, and
//! of a few bits.

use super::image::ImageError;

/// The bytes of a file, with the order in which it writes its numbers.
#[derive(Clone, Copy)]
pub(super) struct Numbers<'a> {
    pub(super) data: &'a [u8],
    pub(super) is_little: bool,
}

impl Numbers<'_> {
    /// The number of `length` bytes at `at`. Past the end of the file there is none.
    pub(super) fn read(self, at: usize, length: usize) -> Result<usize, ImageError> {
        let bytes = at
            .checked_add(length)
            .and_then(|end| self.data.get(at..end));
        let bytes = bytes.ok_or(ImageError::Damaged)?;
        let add = |number: usize, byte: &u8| number << 8 | usize::from(*byte);
        Ok(if self.is_little {
            bytes.iter().rev().fold(0, add)
        } else {
            bytes.iter().fold(0, add)
        })
    }

    pub(super) fn short(self, at: usize) -> Result<usize, ImageError> {
        self.read(at, 2)
    }

    pub(super) fn long(self, at: usize) -> Result<usize, ImageError> {
        self.read(at, 4)
    }
}

/// Number `index` of a row whose numbers have `depth` bits, the greatest first.
/// Past the end of the row it is nothing.
pub(super) fn sample(row: &[u8], index: usize, depth: usize) -> usize {
    let byte = |at: usize| row.get(at).copied().map_or(0, usize::from);
    if depth == 16 {
        return byte(index * 2) << 8 | byte(index * 2 + 1);
    }
    let bit = index * depth;
    byte(bit / 8) >> (8 - depth - bit % 8) & ((1 << depth) - 1)
}

/// `value` of `most`, as a number of eight bits.
pub(super) fn eight(value: usize, most: usize) -> u8 {
    u8::try_from(value * 255 / most).unwrap_or(u8::MAX)
}
