// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Keystroke unescaping and sanitization shared by direct sessions and MCP.
//! Port of `provide.uterm.sanitizer` (Go package `sanitizer`).

use std::sync::LazyLock;

use regex::{Captures, Regex};

/// Mirrors the Python `max_bytes=4096` default.
pub const DEFAULT_MAX_BYTES: usize = 4096;

// `(?s)` mirrors Python's `re.DOTALL` so `\<newline>` is matched (and preserved).
static ESCAPE_PATTERN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?s)\\(?:x([0-9a-fA-F]{2})|u([0-9a-fA-F]{4})|(.))").ok());

/// Translate terminal-relevant escape sequences in `raw`.
///
/// A `\uD800`..`\uDFFF` escape names a lone surrogate, which a Rust `String`
/// cannot hold; it becomes U+FFFD (as in the Go port).
pub fn unescape_keys(raw: &str) -> String {
    let Some(pattern) = ESCAPE_PATTERN.as_ref() else {
        return raw.to_owned();
    };
    pattern
        .replace_all(raw, |caps: &Captures<'_>| {
            if let Some(hex) = caps.get(1).or_else(|| caps.get(2)) {
                let code = u32::from_str_radix(hex.as_str(), 16).ok();
                return code
                    .and_then(char::from_u32)
                    .unwrap_or(char::REPLACEMENT_CHARACTER)
                    .to_string();
            }
            match &caps[3] {
                "n" => "\n".to_owned(),
                "r" => "\r".to_owned(),
                "t" => "\t".to_owned(),
                "e" => "\x1b".to_owned(),
                "0" => "\0".to_owned(),
                simple @ ("\\" | "'" | "\"") => simple.to_owned(),
                _ => caps[0].to_owned(),
            }
        })
        .into_owned()
}

/// ASCII printable 0x20-0x7E plus `\t \n \r \v \f`, ETX (Ctrl-C) and ESC —
/// Python's `set(string.printable) | {"\r", "\n", "\t", "\x03", "\x1b"}`.
fn allowed(c: char) -> bool {
    matches!(
        c,
        ' '..='~' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x03' | '\x1b'
    )
}

/// Filter non-printable characters while preserving terminal input controls,
/// then truncate to `max_bytes`. The allowed set is pure ASCII, so the byte cut
/// can never split a character.
#[must_use]
pub fn sanitize_keystrokes(keys: &str, max_bytes: usize) -> String {
    let mut filtered: String = keys.chars().filter(|&c| allowed(c)).collect();
    filtered.truncate(max_bytes);
    filtered
}

/// Unescape then sanitize keystrokes.
#[must_use]
pub fn prepare_keystrokes(raw: &str, max_bytes: usize) -> String {
    sanitize_keystrokes(&unescape_keys(raw), max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_keys_table() {
        let cases = [
            (r"hello\r", "hello\r"),
            (r"\n\r\t\e\0", "\n\r\t\x1b\0"),
            (r"\\", r"\"),
            (r#"\'\""#, "'\""),
            (r"\x1b[A", "\x1b[A"),
            (r"\x41", "A"),
            ("\\u2192", "→"),
            ("A", "A"),
            ("→", "→"),
            (r"\q", r"\q"),
            ("\\\n", "\\\n"),
            ("plain", "plain"),
            ("trailing\\", "trailing\\"),
            (r"\xZZ", r"\xZZ"),
            (r"\x1", r"\x1"),
            (r"\uD800", "\u{fffd}"),
        ];
        for (input, want) in cases {
            assert_eq!(unescape_keys(input), want, "{input:?}");
        }
    }

    #[test]
    fn sanitize_filters_and_truncates() {
        let kept = "abc\x03\x1b[A\r\n\t\x0b\x0c";
        assert_eq!(sanitize_keystrokes(kept, DEFAULT_MAX_BYTES), kept);
        assert_eq!(
            sanitize_keystrokes("a\0b\x7fc→d\x02", DEFAULT_MAX_BYTES),
            "abcd"
        );
        assert_eq!(sanitize_keystrokes(" ~", DEFAULT_MAX_BYTES), " ~");
        assert_eq!(sanitize_keystrokes(&"x".repeat(5000), 4096).len(), 4096);
        assert_eq!(sanitize_keystrokes("abc", 2), "ab");
    }

    #[test]
    fn prepare_unescapes_then_filters() {
        assert_eq!(
            prepare_keystrokes(r"ls -la\r", DEFAULT_MAX_BYTES),
            "ls -la\r"
        );
        assert_eq!(prepare_keystrokes(r"a\0b", DEFAULT_MAX_BYTES), "ab");
    }
}
