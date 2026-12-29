// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! UTF-8 decoding with `errors="replace"`, whole and incremental.
//!
//! The standard library reports one error per maximal subpart of an
//! ill-formed sequence, which is where Python puts each U+FFFD.

/// Decodes `data`, appending to `out`. Returns the number of trailing bytes
/// that form an incomplete but still valid sequence, which are not decoded.
fn decode_into(mut data: &[u8], out: &mut String) -> usize {
    loop {
        let Err(err) = std::str::from_utf8(data) else {
            out.push_str(&String::from_utf8_lossy(data));
            return 0;
        };
        let (valid, rest) = data.split_at(err.valid_up_to());
        out.push_str(&String::from_utf8_lossy(valid));
        let Some(bad) = err.error_len() else {
            return rest.len();
        };
        out.push(char::REPLACEMENT_CHARACTER);
        data = &rest[bad..];
    }
}

/// Decodes a complete message, like `bytes.decode("utf-8", "replace")`.
#[must_use]
pub fn decode_utf8(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// Stateful decoder mirroring Python's incremental UTF-8 decoder with
/// `errors="replace"`: a sequence split between reads is held until complete.
#[derive(Debug, Default)]
pub struct Utf8Decoder {
    /// The incomplete tail of the last read, at most three bytes.
    held: Vec<u8>,
}

impl Utf8Decoder {
    /// Ends the stream, replacing an incomplete final character once.
    pub(crate) fn finish(&mut self) -> &'static str {
        if self.held.is_empty() {
            return "";
        }
        self.held.clear();
        "�"
    }

    /// Returns the text decodable now, retaining any incomplete tail.
    pub fn decode(&mut self, data: &[u8]) -> String {
        let joined;
        let input = if self.held.is_empty() {
            data
        } else {
            self.held.extend_from_slice(data);
            joined = std::mem::take(&mut self.held);
            &joined
        };
        let mut out = String::with_capacity(input.len());
        let pending = decode_into(input, &mut out);
        self.held.extend_from_slice(&input[input.len() - pending..]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits() {
        let mut d = Utf8Decoder::default();
        assert_eq!(d.decode(b"hello"), "hello");
        assert_eq!(d.decode(b"a\xe2"), "a");
        assert_eq!(d.decode(b"\x82\xacb"), "€b");
        assert_eq!(d.decode(b"\xf0\x9f"), "");
        assert_eq!(d.decode(b"\x98\x80"), "\u{1f600}");
        assert_eq!(d.decode(b"\xff") + &d.decode(b"\xfe"), "\u{fffd}\u{fffd}");
        assert_eq!(d.decode(b"\xe2A"), "\u{fffd}A");
    }

    #[test]
    fn whole() {
        assert_eq!(decode_utf8(b"hi"), "hi");
        assert_eq!(decode_utf8(b"\xff"), "\u{fffd}");
        assert_eq!(decode_utf8(b"\xe2\x82\xac"), "€");
    }

    /// `bytes.decode("utf-8", errors="replace")` results from `CPython`.
    const VECTORS: &[(&[u8], &str)] = &[
        (b"\xe2\x82x", "\u{fffd}x"),
        (b"\xe0\x80", "\u{fffd}\u{fffd}"),
        (b"\xe0\xa0x", "\u{fffd}x"),
        (b"\xed\xa0\x80", "\u{fffd}\u{fffd}\u{fffd}"),
        (b"\xed\x9fx", "\u{fffd}x"),
        (b"\xe1\x80x", "\u{fffd}x"),
        (b"\xee\x80x", "\u{fffd}x"),
        (b"\xef\xbfx", "\u{fffd}x"),
        (b"\xe1\xc0", "\u{fffd}\u{fffd}"),
        (b"\xe2\x7f", "\u{fffd}\x7f"),
        (b"\xc1\x80", "\u{fffd}\u{fffd}"),
        (b"\xf0\x8f", "\u{fffd}\u{fffd}"),
        (b"\xf0\x90\x80x", "\u{fffd}x"),
        (b"\xf1\x80\x80x", "\u{fffd}x"),
        (b"\xf3\xbf\xbfx", "\u{fffd}x"),
        (b"\xf4\x90\x80\x80", "\u{fffd}\u{fffd}\u{fffd}\u{fffd}"),
        (b"\xf4\x8f\xbfx", "\u{fffd}x"),
        (b"\xf5\x80", "\u{fffd}\u{fffd}"),
        (b"a\xc0\xafb", "a\u{fffd}\u{fffd}b"),
        (b"\xc2x", "\u{fffd}x"),
        (b"\xdf\xc0", "\u{fffd}\u{fffd}"),
        (b"\x80\x80", "\u{fffd}\u{fffd}"),
        (b"\xf0\x9f\x98", "\u{fffd}"),
        (b"\xef\xbf\xbd", "\u{fffd}"),
    ];

    #[test]
    fn matches_python() {
        for &(input, want) in VECTORS {
            assert_eq!(decode_utf8(input), want, "{input:?}");
            // A trailing "|" ends any sequence still held.
            let mut d = Utf8Decoder::default();
            let got = d.decode(input) + &d.decode(b"|");
            assert_eq!(got, format!("{want}|"), "{input:?}");
        }
    }

    #[test]
    fn any_split_decodes_as_the_whole() {
        let mut inputs: Vec<Vec<u8>> = vec![
            "中é\u{1f600} café".into(),
            b"\xf0\xe2\x82|".to_vec(),
            b"\xe2\x82\xe2\x82\xac|".to_vec(),
        ];
        inputs.extend(VECTORS.iter().map(|(v, _)| [b"a", *v, b"|"].concat()));
        for input in inputs {
            let want = decode_utf8(&input);
            for i in 0..=input.len() {
                for j in i..=input.len() {
                    let mut d = Utf8Decoder::default();
                    let got: String = [&input[..i], &input[i..j], &input[j..]]
                        .iter()
                        .map(|part| d.decode(part))
                        .collect();
                    assert_eq!(got, want, "{input:?} split at {i} and {j}");
                }
            }
        }
    }
}
