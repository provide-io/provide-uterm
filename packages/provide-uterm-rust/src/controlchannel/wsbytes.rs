// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Lossless byte ↔ string shim for the control-frame stream.
//!
//! Latin-1 maps bytes `0x00..=0xFF` to `U+0000..=U+00FF` one-to-one. CP437 is
//! not a valid shim: it has no code point for `U+0080..=U+009F`, so a round
//! trip through it would destroy those bytes. CP437 decoding happens exactly
//! once, inside the terminal emulator.

/// Coerces a binary WebSocket frame into the string form the decoder expects.
///
/// Text frames go to the decoder directly.
#[must_use]
pub fn ws_bytes_to_channel_str(raw: &[u8]) -> String {
    raw.iter().copied().map(char::from).collect()
}

/// Recovers raw terminal bytes from decoded channel data.
///
/// Inverse of [`ws_bytes_to_channel_str`]. Characters above `U+00FF` have no
/// latin-1 form and become `?`.
#[must_use]
pub fn channel_str_to_bytes(data: &str) -> Vec<u8> {
    data.chars()
        .map(|c| u8::try_from(c).unwrap_or(b'?'))
        .collect()
}
