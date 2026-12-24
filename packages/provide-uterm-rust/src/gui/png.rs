// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! PNG encoding, byte-identical to the Python, Go, TypeScript and C# ports:
//! colour type 6, filter 0 on every row, zlib level 9 with the run-length
//! strategy. A library encoder would choose any of those differently.

use super::zlibrle::zlib_compress_rle;
use super::{GuiError, RgbaImage};

const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Largest screen encoded: the biggest [`RgbaImage`].
pub const MAX_PIXEL_BYTES: usize = 8192 * 8192 * 4;

/// Encode RGBA8888 `pixels`; bytes beyond the screen are ignored.
///
/// # Errors
/// [`GuiError::InvalidDimensions`] for a side under 1 or a screen over
/// [`MAX_PIXEL_BYTES`]; [`GuiError::PixelBufferTooShort`].
pub fn encode_rgba(width: i64, height: i64, pixels: &[u8]) -> Result<Vec<u8>, GuiError> {
    let side = |v: i64| u32::try_from(v).ok().filter(|&v| v > 0);
    let (Some(width), Some(height)) = (side(width), side(height)) else {
        return Err(GuiError::InvalidDimensions);
    };
    let size = (width as usize).checked_mul(4).and_then(|row| {
        let need = row.checked_mul(height as usize)?;
        (need <= MAX_PIXEL_BYTES).then_some((row, need))
    });
    let Some((row_len, need)) = size else {
        return Err(GuiError::InvalidDimensions);
    };
    if pixels.len() < need {
        return Err(GuiError::PixelBufferTooShort {
            need,
            got: pixels.len(),
        });
    }

    let mut raw = Vec::with_capacity(need + height as usize);
    for row in pixels[..need].chunks_exact(row_len) {
        raw.push(0); // filter None
        raw.extend_from_slice(row);
    }

    let mut ihdr = [0u8; 13];
    ihdr[..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // truecolour with alpha

    let mut out = SIGNATURE.to_vec();
    write_chunk(&mut out, *b"IHDR", &ihdr);
    write_chunk(&mut out, *b"IDAT", &zlib_compress_rle(&raw));
    write_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

/// Encode a framebuffer.
///
/// # Errors
/// As [`encode_rgba`].
pub fn encode_image(image: &RgbaImage) -> Result<Vec<u8>, GuiError> {
    encode_rgba(
        i64::from(image.width()),
        i64::from(image.height()),
        image.pixels(),
    )
}

fn write_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    // A PNG chunk length is 32 bits; MAX_PIXEL_BYTES keeps data far below.
    let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&length.to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// CRC-32 (IEEE), as PNG chunks use it.
pub(super) fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, entry) in (0u32..).zip(table.iter_mut()) {
        *entry = (0..8).fold(n, |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg()));
    }
    !data.iter().fold(!0u32, |c, &b| {
        table[usize::from(c.to_le_bytes()[0] ^ b)] ^ (c >> 8)
    })
}
