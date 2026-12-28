// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of `screen_test.go` and `escape_test.go`.

use super::*;

#[test]
fn normalize() {
    let cases = [
        ("", ""),
        ("hello world", "hello world"),
        ("\x1b[1;31mred\x1b[0m", "red"),
        ("\x1b[1;36mhello\x1b[0m", "hello"),
        ("\x1b[1;2;3;4;5;6;7;8;9mtext", "text"),
        ("a\r\nb", "a\nb"),
        ("line1\rline2", "line1\nline2"),
        ("a\r\nb\rc\nd", "a\nb\nc\nd"),
        ("line1\nline2\nline3", "line1\nline2\nline3"),
        ("\u{ff}\u{fb}\x01text", "\u{ff}\u{fb}\x01text"),
        ("a\x1bMb", "ab"),
        ("\x1b[", ""),
        ("a\x1bmb", "a\x1bmb"),
        ("1;31mSOME TEXT", "SOME TEXT"),
        ("0m<X", "<X"),
        ("line\n42mREADY", "line\nREADY"),
        ("1;31msome text", "1;31msome text"),
        ("x1;31mSOME", "x1;31mSOME"),
        ("1;31m", ""),
        ("1;31m\n2;32mtext", "\n2;32mtext"),
        ("before\n1;31m\x1bmore", "before\n\x1bmore"),
        ("x 1;31m y", "x  y"),
        ("1;31m 2;32m x", "  x"),
        ("1;31m2;32m x", "1;31m2;32m x"),
        ("1234m ", "1234m "),
        ("12;345;6m ", " "),
        ("1;;2m ", "1;;2m "),
        (";1m ", ";1m "),
        ("1;m ", "1;m "),
        ("x 12", "x 12"),
        ("m ", "m "),
        ("\t7m\t", "\t\t"),
        ("\u{a0}7m\t", "\u{a0}\t"),
        ("\x1c7m\x1c", "\x1c\x1c"),
        ("\u{661}\u{662}m ", " "),
        ("x\r1;31m y", "x\n y"),
        ("x 31m\n", "x \n"),
    ];
    for (input, want) in cases {
        assert_eq!(normalize_terminal_text(input), want, "{input:?}");
    }
    assert_eq!(strip_ansi("line1\r\nline2"), "line1\nline2");
    assert_eq!(strip_ansi(""), "");
}

#[test]
fn action_tags() {
    let long = "x".repeat(80);
    let cases: [(&str, i64, &[&str]); 15] = [
        ("Press <Move> to continue", 8, &["Move"]),
        ("<Attack> or <Retreat>", 8, &["Attack", "Retreat"]),
        ("<Move> then <Move>", 8, &["Move"]),
        ("<Move> and <move>", 8, &["Move"]),
        ("<A> then <A> then <B>", 8, &["A", "B"]),
        ("", 8, &[]),
        ("no tags here", 8, &[]),
        ("< > <Real>", 8, &["Real"]),
        ("<  Padded  >", 8, &["Padded"]),
        ("<Tag1> <Tag2> <Tag3>", 0, &["Tag1"]),
        ("<Only>", 0, &["Only"]),
        ("<a<b>", 8, &["b"]),
        ("<a> <b>", -5, &["a"]),
        ("<a\nb>", 8, &[]),
        ("<ÄB> <äb>", 8, &["ÄB"]),
    ];
    for (input, max, want) in cases {
        assert_eq!(extract_action_tags(input, max), want, "{input:?}");
    }
    assert_eq!(
        extract_action_tags(&format!("<{long}>"), 8),
        std::slice::from_ref(&long)
    );
    assert_eq!(extract_action_tags(&format!("<{long}x>"), 8).len(), 0);
    let many = ('A'..='T').fold(String::new(), |acc, c| acc + "<Tag" + &c.to_string() + "> ");
    assert_eq!(extract_action_tags(&many, 3).len(), 3);
    assert_eq!(extract_action_tags(&many, DEFAULT_MAX_ACTION_TAGS).len(), 8);
}

#[test]
fn clean_screen() {
    let padding = " ".repeat(80);
    let clean = |s: &str| clean_screen_for_display(s, DEFAULT_MAX_SCREEN_LINES);
    assert_eq!(clean("line one\nline two\n"), ["line one", "line two", ""]);
    assert_eq!(
        clean(&format!("content\n{padding}\nmore content")),
        ["content", "more content"]
    );
    assert_eq!(clean("line1\n  \nline3"), ["line1", "  ", "line3"]);
    assert_eq!(clean(&format!("{padding}x")), [format!("{padding}x")]);
    let lines: Vec<String> = (0..10).map(|i| format!("line {i}")).collect();
    assert_eq!(
        clean_screen_for_display(&lines.join("\n"), 3),
        ["line 0", "line 1", "line 2"]
    );
    assert_eq!(clean(&vec!["content line"; 31].join("\n")).len(), 30);
    assert_eq!(clean(""), [""]);
}

const PREFIX: &str = "ab";
const SUFFIX: &str = "\n!";

fn assert_carried_correctly(seq: &str) {
    let whole = static_regex(&format!(r"\A(?:{})\z", ANSI_ESCAPE.as_str()));
    assert!(whole.is_match(seq), "{seq:?} is not stripped");
    let expected = strip_ansi(&format!("{PREFIX}{seq}{SUFFIX}"));
    assert_eq!(expected, format!("{PREFIX}{SUFFIX}"), "{seq:?}");
    for cut in 0..=seq.len() {
        let (sent, unsent) = seq.split_at(cut);
        let head = format!("{PREFIX}{sent}");
        let (complete, carry) = split_incomplete_escape(&head, MAX_ESCAPE_CARRY);
        assert_eq!(format!("{complete}{carry}"), head);
        if cut > 0 && cut < seq.len() {
            assert_eq!(carry, sent, "{seq:?} cut {cut}");
        }
        if cut == 0 {
            assert_eq!(carry, "");
        }
        let rest = format!("{carry}{unsent}{SUFFIX}");
        assert_eq!(
            strip_ansi(complete) + &strip_ansi(&rest),
            expected,
            "{seq:?} cut {cut}"
        );
    }
}

#[test]
fn every_enumerated_sequence_is_carried_at_every_cut() {
    let mut seqs: Vec<String> = (0x40u8..0x60)
        .map(|c| format!("\x1b{}", c as char))
        .collect();
    for p in ["", "1", "38;2;255;0;0", "?25", "<=>", "0;1:2"] {
        for i in ["", " ", "!", "/ "] {
            for f in 0x40u8..0x7f {
                seqs.push(format!("\x1b[{p}{i}{}", f as char));
            }
        }
    }
    assert_eq!(seqs.len(), 32 + 6 * 4 * 63);
    for seq in &seqs {
        assert_carried_correctly(seq);
    }
}

#[test]
fn random_sequences_are_carried_at_every_cut() {
    // A fixed-seed linear congruential generator: reproducible, no crate.
    let mut state: u64 = 1;
    let mut below = move |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % n
    };
    let byte =
        |base: u8, offset: u64| char::from(base + u8::try_from(offset).expect("small offset"));
    for _ in 0..2000 {
        let seq = if below(4) == 0 {
            format!("\x1b{}", byte(0x40, below(0x20)))
        } else {
            let mut s = String::from("\x1b[");
            for _ in 0..below(40) {
                s.push(byte(0x30, below(0x10)));
            }
            for _ in 0..below(8) {
                s.push(byte(0x20, below(0x10)));
            }
            s.push(byte(0x40, below(0x3f)));
            s
        };
        if seq.len() <= MAX_ESCAPE_CARRY {
            assert_carried_correctly(&seq);
        }
    }
}

#[test]
fn split_examples() {
    let at_bound = format!("\x1b[{}", "1".repeat(MAX_ESCAPE_CARRY - 2));
    let past_bound = format!("\x1b[{}", "1".repeat(MAX_ESCAPE_CARRY - 1));
    let cases = [
        ("", "", ""),
        ("plain", "plain", ""),
        ("a\x1b", "a", "\x1b"),
        ("a\x1b[", "a", "\x1b["),
        ("a\x1b[38;2;255", "a", "\x1b[38;2;255"),
        ("a\x1b[1 ", "a", "\x1b[1 "),
        ("a\x1b[1mb", "a\x1b[1mb", ""),
        ("a\x1b[1m", "a\x1b[1m", ""),
        ("a\x1bc", "a\x1bc", ""),
        ("\x1b[1m\x1b[3", "\x1b[1m", "\x1b[3"),
        ("a\x1b[1é", "a\x1b[1é", ""),
        (at_bound.as_str(), "", at_bound.as_str()),
        (past_bound.as_str(), past_bound.as_str(), ""),
    ];
    for (input, complete, carry) in cases {
        assert_eq!(
            split_incomplete_escape(input, MAX_ESCAPE_CARRY),
            (complete, carry),
            "{input:?}"
        );
    }
}

#[test]
fn max_carry_is_configurable() {
    assert_eq!(MAX_ESCAPE_CARRY, 64);
    assert_eq!(split_incomplete_escape("x\x1b[12", 4), ("x", "\x1b[12"));
    assert_eq!(split_incomplete_escape("x\x1b[123", 4), ("x\x1b[123", ""));
}

#[test]
fn escape_grammar_matches_the_reference() {
    assert_eq!(ANSI_ESCAPE.as_str(), "\x1b(?:\\[[0-?]*[ -/]*[@-~]|[@-_])");
    assert_eq!(INCOMPLETE_ESCAPE.as_str(), "\\A\x1b(?:\\[[0-?]*[ -/]*)?\\z");
}
