// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of `dialects_test.go`.

use super::*;

fn check(f: fn(&str) -> String, cases: &[(&str, &str)]) {
    for (input, want) in cases {
        assert_eq!(f(input), *want, "input {input:?}");
    }
}

#[test]
fn pipe_codes_exact() {
    let mut codes: Vec<String> = Vec::new();
    for sgr in [
        30, 34, 32, 36, 31, 35, 33, 37, 90, 94, 92, 96, 91, 95, 93, 97, 40, 44, 42, 46, 41, 45, 43,
        47,
    ] {
        codes.push(format!("\x1b[{sgr}m"));
    }
    for (i, want) in codes.iter().enumerate() {
        assert_eq!(handle_pipe_codes(&format!("|{i:02}")), *want);
    }
    check(
        handle_pipe_codes,
        &[
            ("|24", "|24"),
            ("|99", "|99"),
            ("|4 text", "|4 text"),
            ("|234", "\x1b[47m4"),
            ("plain", "plain"),
        ],
    );
    let mixed = handle_pipe_codes("|04Red |02Green");
    for want in ["\x1b[31m", "\x1b[32m", "Red ", "Green"] {
        assert!(mixed.contains(want), "{mixed:?}");
    }
}

#[test]
fn tilde_codes_exact() {
    let groups: [(&str, &str); 9] = [
        ("1gG", "\x1b[0;1;32m"),
        ("2wW", "\x1b[0;1;37m"),
        ("3cC", "\x1b[0;1;36m"),
        ("4rRE", "\x1b[0;1;31m"),
        ("5mM", "\x1b[0;1;35m"),
        ("6yY", "\x1b[0;1;33m"),
        ("7dD", "\x1b[0;37m"),
        ("bB", "\x1b[0;1;34m"),
        ("0", "\x1b[0m"),
    ];
    for (codes, want) in groups {
        for code in codes.chars() {
            assert_eq!(handle_tilde_codes(&format!("~{code}")), want, "~{code}");
        }
    }
    check(
        handle_tilde_codes,
        &[
            ("~", "~"),
            ("~Z", "~Z"),
            ("~x", "~x"),
            ("A~ZB", "A~ZB"),
            ("~~1", "~~1"),
            ("plain", "plain"),
        ],
    );
}

#[test]
fn brace_tokens_exact() {
    check(
        handle_brace_tokens,
        &[
            ("{+c}", "\x1b[1;36m"),
            ("{-c}", "\x1b[0;36m"),
            ("{+r}", "\x1b[1;31m"),
            ("{-r}", "\x1b[0;31m"),
            ("{+g}", "\x1b[1;32m"),
            ("{-g}", "\x1b[0;32m"),
            ("{+y}", "\x1b[1;33m"),
            ("{-y}", "\x1b[0;33m"),
            ("{+b}", "\x1b[1;34m"),
            ("{-b}", "\x1b[0;34m"),
            ("{+m}", "\x1b[1;35m"),
            ("{-m}", "\x1b[0;35m"),
            ("{+w}", "\x1b[1;37m"),
            ("{+Bw}", "\x1b[1;37m"),
            ("{-w}", "\x1b[0;37m"),
            ("{+k}", "\x1b[1;30m"),
            ("{-k}", "\x1b[0;30m"),
            ("{-x}", "\x1b[0m"),
            ("{NK}", "\x1b[0m"),
            ("{T}", "\x1b[1m"),
            ("{t}", "\x1b[0m"),
            ("{+z}", "{+z}"),
            ("{-Bw}", "{-Bw}"),
            ("{+r", "{+r"),
            ("{", "{"),
            ("{xr}", "{xr}"),
            ("A{+r}B", "A\x1b[1;31mB"),
            ("{+B}{+Bw}", "{+B}\x1b[1;37m"),
            ("plain", "plain"),
        ],
    );
}

#[test]
fn extended_tokens_exact() {
    check(
        handle_extended_tokens,
        &[
            ("{P0}", "\x1b[30m"),
            ("{P7}", "\x1b[37m"),
            ("{P8}", "\x1b[90m"),
            ("{P15}", "\x1b[97m"),
            ("{P16}", "\x1b[30m"),
            ("{T0}", "\x1b[40m"),
            ("{T7}", "\x1b[47m"),
            ("{T8}", "\x1b[100m"),
            ("{T15}", "\x1b[107m"),
            ("{T16}", "\x1b[40m"),
            ("{F0}", "\x1b[38;5;0m"),
            ("{F196}", "\x1b[38;5;196m"),
            ("{F255}", "\x1b[38;5;255m"),
            ("{F300}", "\x1b[38;5;300m"),
            ("{F007}", "\x1b[38;5;7m"),
            ("{B0}", "\x1b[48;5;0m"),
            ("{B45}", "\x1b[48;5;45m"),
            ("{B300}", "\x1b[48;5;300m"),
            ("{F1234}", "{F1234}"),
            ("{Fx}", "{Fx}"),
            ("a{F1}b{B2}c", "a\x1b[38;5;1mb\x1b[48;5;2mc"),
            ("plain", "plain"),
        ],
    );
}

#[test]
fn emit_color_exact() {
    assert_eq!(emit_color('-', 'x'), "\x1b[0m");
    assert_eq!(emit_color('+', 'x'), "\x1b[0m");
    assert_eq!(emit_color('+', 'r'), "\x1b[0;1;31m");
    assert_eq!(emit_color('-', 'r'), "\x1b[0;31m");
    assert_eq!(emit_color('+', 'z'), "");
}

type Section = (&'static str, fn(&str) -> String);

/// The sections for each dialect of the `CPython` corpus; the handlers are private,
/// so they are replayed here rather than in `tests/`.
#[test]
fn per_dialect_golden_records() {
    const GOLDEN: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/ansi_golden.json"
    );
    let raw = std::fs::read_to_string(GOLDEN).expect(GOLDEN);
    let golden: serde_json::Value = serde_json::from_str(&raw).expect(GOLDEN);
    let sections: [Section; 4] = [
        ("extended_tokens", handle_extended_tokens),
        ("tilde_codes", handle_tilde_codes),
        ("brace_tokens", handle_brace_tokens),
        ("pipe_codes", handle_pipe_codes),
    ];
    for (section, handler) in sections {
        let records = golden[section].as_array().expect(section);
        assert!(!records.is_empty(), "{section} is empty");
        for r in records {
            let text = r["text"].as_str().expect("text");
            assert_eq!(handler(text), r["out"], "{section}: {text:?}");
        }
    }
    for r in golden["dialect_divergences"]
        .as_array()
        .expect("divergences")
    {
        let text = r["text"].as_str().expect("text");
        assert_eq!(handle_extended_tokens(text), r["extended"], "{text:?}");
        assert_eq!(handle_pipe_codes(text), r["pipe"], "{text:?}");
    }
}
