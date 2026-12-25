// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;

use super::*;

/// The echo, completed lines and current line after `keys`.
fn typed(keys: &str) -> (String, Vec<String>, String) {
    let mut buffer = LineBuffer::new();
    buffer.feed(keys);
    let (echo, completed) = (buffer.take_echo(), buffer.take_completed());
    assert!(buffer.take_echo().is_empty() && buffer.take_completed().is_empty());
    (echo, completed, buffer.current_line().to_owned())
}

#[test]
fn keys() {
    // Keys, echo, completed lines, current line.
    let cases: [(&str, &str, &[&str], &str); 24] = [
        ("hi", "hi", &[], "hi"),
        ("\t", "\t", &[], "\t"),
        ("a❯b", "a❯b", &[], "a❯b"),
        ("hello\r", "hello\r\n", &["hello"], ""),
        ("abc\r\nd", "abc\r\nd", &["abc"], "d"),
        ("line\n", "line\r\n", &["line"], ""),
        ("\r", "\r\n", &[""], ""),
        ("\r\r\n\n", "\r\n\r\n\r\n", &["", "", ""], ""),
        ("ab\x7f", "ab\x08 \x08", &[], "a"),
        ("ab\x08", "ab\x08 \x08", &[], "a"),
        ("\x7f", "", &[], ""),
        ("partial\x03", "partial^C\r\n", &["\x03"], ""),
        ("hello\x04", "hello\r\n", &["hello"], ""),
        ("\x04", "\r\n", &["\x04"], ""),
        ("\x01\x1f", "", &[], ""),
        ("\x1b[A", "", &[], ""),
        ("\x1b[1;2Ax", "x", &[], "x"),
        ("\x1bOA", "", &[], ""),
        ("\x1b", "", &[], ""),
        ("\x1b[", "", &[], ""),
        ("\x1bO", "", &[], ""),
        ("\x1b[12", "", &[], ""),
        // No final byte: the character is typed.
        ("\x1b[1é", "é", &[], "é"),
        ("\x1bx", "x", &[], "x"),
    ];
    for (keys, echo, completed, current) in cases {
        let want = (
            echo.to_owned(),
            completed.iter().map(|&line| line.to_owned()).collect(),
            current.to_owned(),
        );
        assert_eq!(typed(keys), want, "{keys:?}");
    }
}

#[test]
fn line_cap() {
    let mut buffer = LineBuffer::with_max_line(3).unwrap();
    buffer.feed("abéde\x7fz!");
    assert_eq!(buffer.current_line(), "abz");
    assert_eq!(buffer.take_echo(), "abé\x08 \x08z");
    for bad in [0, MAX_MAX_LINE + 1, usize::MAX] {
        assert_eq!(
            LineBuffer::with_max_line(bad).err(),
            Some(InvalidMaxLine(bad))
        );
    }
    assert_eq!(
        InvalidMaxLine(0).to_string(),
        "max line length 0 is outside 1..=1048576"
    );
}

#[test]
fn clear() {
    let mut buffer = LineBuffer::default();
    buffer.feed("something");
    buffer.clear();
    assert_eq!(
        (buffer.take_echo().as_str(), buffer.current_line()),
        ("", "")
    );
}

proptest! {
    /// Splitting input anywhere but in an escape sequence or CR LF changes
    /// nothing, and lines keep to the cap.
    #[test]
    fn chunking_does_not_matter(keys in "[a-c\u{e9}\x01\x03\x04\x08\t\r\x7f]{0,40}", cap in 1..6_usize) {
        let mut whole = LineBuffer::with_max_line(cap).unwrap();
        whole.feed(&keys);
        let mut chunked = LineBuffer::with_max_line(cap).unwrap();
        for key in keys.chars() {
            chunked.feed(&key.to_string());
        }
        prop_assert_eq!(whole.current_line(), chunked.current_line());
        prop_assert_eq!(whole.take_echo(), chunked.take_echo());
        let lines = whole.take_completed();
        prop_assert!(lines.iter().all(|line| line.chars().count() <= cap));
        prop_assert_eq!(lines, chunked.take_completed());
    }

    #[test]
    fn any_input_is_accepted(keys in any::<String>(), escapes in "(\x1b|\\[|O|[0-9;]|\\PC){0,30}") {
        for keys in [keys, escapes] {
            let mut buffer = LineBuffer::new();
            buffer.feed(&keys);
            prop_assert!(!buffer.current_line().contains(|c: char| c < ' ' && c != '\t'));
        }
    }
}
