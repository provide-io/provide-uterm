// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Incremental UTF-8 decoding.

/// Decodes a byte stream to text across arbitrary chunk boundaries, replacing
/// malformed sequences with U+FFFD exactly as `CPython`'s incremental decoder
/// does with `errors="replace"`.
///
/// A character split between two chunks is held back until its remaining
/// bytes arrive. Decoding each chunk on its own would corrupt it.
#[derive(Clone, Debug, Default)]
pub struct Utf8Decoder {
    /// The incomplete sequence at the end of the last chunk (at most 3 bytes).
    pending: Vec<u8>,
}

impl Utf8Decoder {
    /// Decodes `chunk`, holding back an incomplete trailing character.
    pub fn decode(&mut self, chunk: &[u8]) -> String {
        let mut bytes = std::mem::take(&mut self.pending);
        bytes.extend_from_slice(chunk);
        let mut text = String::with_capacity(bytes.len());
        let mut chunks = bytes.utf8_chunks().peekable();
        while let Some(part) = chunks.next() {
            text.push_str(part.valid());
            let invalid = part.invalid();
            if invalid.is_empty() {
                continue;
            }
            // Only the last sequence can be merely unfinished rather than wrong.
            let unfinished = chunks.peek().is_none()
                && std::str::from_utf8(invalid).is_err_and(|e| e.error_len().is_none());
            if unfinished {
                self.pending = invalid.to_vec();
            } else {
                text.push(char::REPLACEMENT_CHARACTER);
            }
        }
        text
    }

    /// Ends the stream: an incomplete trailing character becomes U+FFFD.
    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        self.pending.clear();
        char::REPLACEMENT_CHARACTER.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::Utf8Decoder;
    use proptest::prelude::*;

    #[test]
    fn a_character_split_across_chunks_survives() {
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.decode(b"x\xc3"), "x");
        assert_eq!(decoder.decode(b"\xa9"), "é");
        assert_eq!(decoder.decode(b"\xf0\x9f"), "");
        assert_eq!(decoder.decode(b"\x98"), "");
        assert_eq!(decoder.decode(b"\x80!"), "😀!");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn a_broken_sequence_is_replaced_once_known_to_be_broken() {
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.decode(b"a\xc3"), "a");
        assert_eq!(decoder.decode(b"b"), "\u{fffd}b");
        assert_eq!(decoder.decode(b"\xe2\x82"), "");
        assert_eq!(decoder.finish(), "\u{fffd}");
        assert_eq!(decoder.finish(), "");
    }

    proptest! {
        /// Any split of any bytes decodes to what decoding them whole does.
        #[test]
        fn chunking_does_not_matter(chunks in prop::collection::vec(
            prop::collection::vec(prop_oneof![any::<u8>(), 0x80u8..0xf5], 0..6), 0..12,
        )) {
            let mut decoder = Utf8Decoder::default();
            let mut text: String = chunks.iter().map(|c| decoder.decode(c)).collect();
            text.push_str(&decoder.finish());
            prop_assert_eq!(text, String::from_utf8_lossy(&chunks.concat()).into_owned());
        }
    }
}
