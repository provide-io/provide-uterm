// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

// Reason: a test asserts by panicking.
#![allow(clippy::expect_used)]

use proptest::prelude::*;
use serde_json::Value;

use super::parse::{Mistake, Pattern};
use super::part::{Item, Part, Width};
use super::{compile, count, is_at_the_end_of, Flags, PatternError, MAX_SEARCHED_CHARS};

fn corpus() -> Value {
    let corpus = include_str!("../../../provide-uterm-ts/testdata/pattern_safety_golden.json");
    serde_json::from_str(corpus).expect("the corpus")
}

fn of_a_guard() -> Flags {
    Flags::IGNORE_CASE | Flags::MULTI_LINE
}

/// Whether what an engine that never goes back cannot do is in `pattern`.
fn is_for_another_engine(pattern: &str) -> bool {
    let kinds = ["(?>", "(?=", "(?!", "(?<=", "(?<!", "(?(", "++", r"\1"];
    kinds.iter().any(|kind| pattern.contains(kind))
}

/// The same patterns are refused, and with the same words.
#[test]
fn golden_pattern_safety() {
    let corpus = corpus();
    for (section, count, for_others) in [
        ("patterns", 108, 4),
        ("prompts", 76, 0),
        ("random", 400, 18),
    ] {
        let mut elsewhere = 0;
        let rows = corpus[section].as_array().expect("rows");
        assert_eq!(rows.len(), count, "{section}");
        for row in rows {
            let pattern = row["pattern"].as_str().expect("a pattern");
            let flags = match row["flags"].as_str() {
                Some("im") => of_a_guard(),
                Some("") | None => Flags::NONE,
                other => panic!("{other:?}"),
            };
            let error = compile(pattern, 256, flags).err();
            if row["safe"] == true && error.is_some() {
                assert!(is_for_another_engine(pattern), "{pattern:?}: {error:?}");
                elsewhere += 1;
                continue;
            }
            let error = error.map(|error| error.to_string());
            assert_eq!(row["error"].as_str(), error.as_deref(), "{pattern:?}");
            assert_eq!(row["safe"], error.is_none(), "{pattern:?}");
        }
        assert_eq!(elsewhere, for_others, "{section}");
    }
}

/// What `CPython` 3.13 says is wrong with a pattern, or that it takes long.
const READINGS: &[(&str, &str)] = &[
    ("a|b)", "unbalanced parenthesis at position 3"),
    ("(?(3)a)", "invalid group reference 3 at position 3"),
    ("(?(3)a|b)(x)(y)(z)", ""),
    ("a|(?<=b+)c", "look-behind requires fixed-width pattern"),
    (
        "(a)?(?(1)b|(?<=c+)d)",
        "look-behind requires fixed-width pattern",
    ),
    ("(?<=a+)b", "look-behind requires fixed-width pattern"),
    ("(?<=a|b)c", ""),
    ("(?<=ab|c)d", "look-behind requires fixed-width pattern"),
    ("(?<=(?:a|bc))d", "look-behind requires fixed-width pattern"),
    (
        "(?<=(a)(?(1)b|c))d",
        "cannot refer to group defined in the same lookbehind subpattern at position 12",
    ),
    ("(?<=(a)b*)c", "look-behind requires fixed-width pattern"),
    (r"(a)(?<=\1)b", ""),
    (
        r"(?<=(a)\1)b",
        "cannot refer to group defined in the same lookbehind subpattern at position 9",
    ),
    (
        "(?<=(?P<n>a)(?P=n))b",
        "cannot refer to group defined in the same lookbehind subpattern at position 18",
    ),
    (
        "(?<=(?(1)a|b))c",
        "cannot refer to an open group at position 9",
    ),
    (
        "(?<=(?(1)a|b))c(d)",
        "cannot refer to an open group at position 9",
    ),
    ("(a)(?<=(?(1)a|b))c", ""),
    ("(?<=(a(?<=b)c))d", ""),
    ("(?<=(?=a)b)c", ""),
    (r"\", "bad escape (end of pattern) at position 0"),
    (r"a\", "bad escape (end of pattern) at position 1"),
    ("(?P<>a)", "missing group name at position 4"),
    ("(?P<", "missing group name at position 4"),
    ("(?P<ab", "missing >, unterminated name at position 4"),
    (
        "(?P<1a>b)",
        "bad character in group name '1a' at position 4",
    ),
    (
        "(?P<a-b>b)",
        "bad character in group name 'a-b' at position 4",
    ),
    ("(?P<é1>b)", ""),
    (
        "(?P<n>a)(?P<n>b)",
        "redefinition of group name 'n' as group 2; was group 1 at position 12",
    ),
    ("(?P=n)", "unknown group name 'n' at position 4"),
    ("(?P<n>a)(?P=n)", ""),
    (
        "(?P<n>(?P=n))",
        "cannot refer to an open group at position 10",
    ),
    ("(?P=n", "missing ), unterminated name at position 4"),
    ("(?P", "unexpected end of pattern at position 3"),
    ("(?Px)", "unknown extension ?Px at position 1"),
    ("(?P!)", "unknown extension ?P! at position 1"),
    ("(?", "unexpected end of pattern at position 2"),
    ("(?<", "unexpected end of pattern at position 3"),
    ("(?<a)", "unknown extension ?<a at position 1"),
    ("(?<!a)b", ""),
    ("(?!)", ""),
    ("a(?!)", ""),
    ("(?=", "missing ), unterminated subpattern at position 0"),
    ("(?=a", "missing ), unterminated subpattern at position 0"),
    ("(?*a)", "unknown extension ?* at position 1"),
    ("(?é)", "unknown extension ?é at position 1"),
    ("(?#c)a", ""),
    ("(?#c", "missing ), unterminated comment at position 0"),
    ("(?>a+)b", ""),
    ("(?>(a)b)c", ""),
    ("(?(n)a|b)", "unknown group name 'n' at position 3"),
    ("(?P<n>a)(?(n)a|b)", ""),
    (
        "(a)(?(1)a|b|c)",
        "conditional backref with more than two branches at position 11",
    ),
    ("(a)(?(0)b)", "bad group number at position 6"),
    (
        "(?(99999999999)b)",
        "invalid group reference 99999999999 at position 3",
    ),
    (
        "(?(1073741823)b)",
        "invalid group reference 1073741823 at position 3",
    ),
    ("(?(01)b)", "invalid group reference 1 at position 3"),
    (
        "(a)(?(1)b",
        "missing ), unterminated subpattern at position 3",
    ),
    ("(?(", "missing group name at position 3"),
    ("(?()a)", "missing group name at position 3"),
    ("(?i", "missing -, : or ) at position 3"),
    ("(?i)a", ""),
    (
        "a(?i)b",
        "global flags not at the start of the expression at position 1",
    ),
    ("(?i-", "missing flag at position 4"),
    (
        "(?i-a",
        "bad inline flags: cannot turn off flags 'a', 'u' and 'L' at position 5",
    ),
    ("(?i-:a)", "missing flag at position 4"),
    ("(?-i:a)", ""),
    ("(?i-s:a)", ""),
    (
        "(?i-i:a)",
        "bad inline flags: flag turned on and off at position 5",
    ),
    ("(?-1:a)", "missing flag at position 3"),
    ("(?-é:a)", "unknown flag at position 3"),
    (
        "(?-u:a)",
        "bad inline flags: cannot turn off flags 'a', 'u' and 'L' at position 4",
    ),
    (
        "(?-L:a)",
        "bad inline flags: cannot turn off flags 'a', 'u' and 'L' at position 4",
    ),
    (
        "(?-iu:a)",
        "bad inline flags: cannot turn off flags 'a', 'u' and 'L' at position 5",
    ),
    ("(?-ii", "missing : at position 5"),
    ("(?-i1:a)", "missing : at position 4"),
    (
        "(?L)a",
        "bad inline flags: cannot use 'L' flag with a str pattern at position 3",
    ),
    (
        "(?iL)a",
        "bad inline flags: cannot use 'L' flag with a str pattern at position 4",
    ),
    (r"(?a)\w", ""),
    (
        "(?au)a",
        "bad inline flags: flags 'a', 'u' and 'L' are incompatible at position 4",
    ),
    (r"(?a:\w)a", ""),
    (
        "(?ua:b)",
        "bad inline flags: flags 'a', 'u' and 'L' are incompatible at position 4",
    ),
    ("(?i1)", "missing -, : or ) at position 3"),
    ("(?ié)", "unknown flag at position 3"),
    (r"(?\:x)", r"unknown extension ?\: at position 1"),
    (
        "(?>(?i)b)",
        "global flags not at the start of the expression at position 3",
    ),
    (
        "(?x: # a)",
        "missing ), unterminated subpattern at position 0",
    ),
    ("(?x)(?-x: # a)", ""),
    (
        "x|(?i)y",
        "global flags not at the start of the expression at position 2",
    ),
    ("(?x)a| # [", ""),
    ("(?x:a| # [\n b)", ""),
    ("#(", "missing ), unterminated subpattern at position 1"),
    ("(?ix)a # b", ""),
    ("(?x)a b # c", ""),
    ("(?x:a b)c d", ""),
    ("(?x) a (?-x: b) | c # d", ""),
    (r"(?x)[ a]\ b", ""),
    ("(?s).*a", ""),
    ("[a", "unterminated character set at position 0"),
    ("[", "unterminated character set at position 0"),
    ("[]", "unterminated character set at position 0"),
    ("[]a]", ""),
    ("[^]a]", ""),
    ("[^a]", ""),
    ("[^a-c]", ""),
    ("[a-]", ""),
    ("[a-", "unterminated character set at position 0"),
    ("[b-a]", "bad character range b-a at position 1"),
    (r"[\d-x]", r"bad character range \d-x at position 1"),
    (r"[a-\d]", r"bad character range a-\d at position 1"),
    (r"[\b\n\x41\u0042\101\0\-]", ""),
    (r"[\8]", r"bad escape \8 at position 1"),
    (r"[\q]", r"bad escape \q at position 1"),
    (r"[\x4]", r"incomplete escape \x4 at position 1"),
    (
        r"[\777]",
        r"octal escape value \777 outside of range 0-0o377 at position 1",
    ),
    ("[aab]", ""),
    ("[a]", ""),
    (r"\x4", r"incomplete escape \x4 at position 0"),
    (r"\u12", r"incomplete escape \u12 at position 0"),
    (r"\U00110000", r"bad escape \U00110000 at position 0"),
    (r"\U0001F600", ""),
    (r"\N", "missing { at position 2"),
    (r"\Na", "missing { at position 2"),
    (r"x(a\1)", "cannot refer to an open group at position 3"),
    (r"\181", "invalid group reference 18 at position 1"),
    (r"\377", ""),
    (r"\U0010ffff", ""),
    (r"prefix\U00110000", r"bad escape \U00110000 at position 6"),
    (r"\N{}", "missing character name at position 3"),
    (r"\N{", "missing character name at position 3"),
    (r"\N{x", "missing }, unterminated name at position 3"),
    (r"\N{x}", "undefined character name 'x' at position 0"),
    (r"[\N{x}]", "undefined character name 'x' at position 1"),
    (r"\0", ""),
    (r"\012", ""),
    (r"\101", ""),
    (
        r"\777",
        r"octal escape value \777 outside of range 0-0o377 at position 0",
    ),
    (r"\1", "invalid group reference 1 at position 1"),
    (r"(a)\1", ""),
    (r"(a)\12", "invalid group reference 12 at position 4"),
    (r"(a)\18", "invalid group reference 18 at position 4"),
    (r"\8", "invalid group reference 8 at position 1"),
    (r"\q", r"bad escape \q at position 0"),
    (r"\é", ""),
    (r"\-", ""),
    (r"\A\Ba\b\Z", ""),
    (r"\d\D\s\S\w\W", ""),
    ("*a", "nothing to repeat at position 0"),
    ("a**", "multiple repeat at position 2"),
    ("a*+b", ""),
    ("a*?b", ""),
    ("a+++", "multiple repeat at position 3"),
    ("^*", "nothing to repeat at position 1"),
    ("a|*", "nothing to repeat at position 2"),
    ("a{,3}", ""),
    ("a{2}", ""),
    ("a{2,}", ""),
    ("a{2,1}", "min repeat greater than max repeat at position 2"),
    ("a{x}", ""),
    ("a{}", ""),
    ("a{", ""),
    ("a{1", ""),
    ("a{1,", ""),
    ("a{4294967294}", "may take too long"),
    ("a{4294967295}", "the repetition number is too large"),
    (
        "a{99999999999999999999}",
        "the repetition number is too large",
    ),
    ("(?:ab)+c", ""),
    ("(?:a|b|c)d", ""),
    ("(?:a|[bc])d", ""),
    ("(?:a|[^b])d", ""),
    ("(?:ab|ac)d", ""),
    ("(?:a|a)b", ""),
    ("|a", ""),
    ("(?:|a)b", ""),
    ("(a", "missing ), unterminated subpattern at position 0"),
    ("(a|b", "missing ), unterminated subpattern at position 0"),
    ("(a))", "unbalanced parenthesis at position 3"),
    (
        "a\n(",
        "missing ), unterminated subpattern at position 2 (line 2, column 1)",
    ),
    (
        "(\n",
        "missing ), unterminated subpattern at position 0 (line 1, column 1)",
    ),
    (
        "a\n\n[z-a]",
        "bad character range z-a at position 4 (line 3, column 2)",
    ),
    (
        "(?P<a\n>b)",
        r"bad character in group name 'a\n' at position 4 (line 1, column 5)",
    ),
    (
        "\n)",
        "unbalanced parenthesis at position 1 (line 2, column 1)",
    ),
];

#[test]
fn patterns_are_read_as_python_does() {
    for &(pattern, wrong) in READINGS {
        let said = match Pattern::read(pattern, Flags::NONE) {
            Err(Mistake::Syntax(why)) => why,
            Err(Mistake::TwoKinds) => "two kinds".to_owned(),
            Ok(read) => match count::check(&read.parts, &read.groups, read.flags) {
                Err(count::Costly) => PatternError::Costly.to_string(),
                Ok(()) => String::new(),
            },
        };
        assert_eq!(said, wrong, "{pattern:?}");
    }
}

#[test]
fn a_refusal_says_why() {
    let refused = |pattern: &str, flags| compile(pattern, 20, flags).expect_err(pattern);
    assert_eq!(refused("(a+)+", of_a_guard()), PatternError::Costly);
    let why = "missing ), unterminated subpattern at position 0";
    assert_eq!(
        refused("(", Flags::NONE),
        PatternError::Invalid(why.to_owned())
    );
    // Python says this one itself, and not that the pattern is wrong.
    let two = refused("(?a)(?u)a", Flags::NONE);
    assert_eq!(two.to_string(), "ASCII and UNICODE flags are incompatible");
    let long = refused(&"\u{e9}".repeat(21), Flags::NONE);
    assert_eq!(long.to_string(), "longer than 20 characters");
    assert!(compile(&"\u{e9}".repeat(20), 20, Flags::NONE).is_ok());
    let costly = refused("[a-\u{e9}]+[\u{f1}-\u{fc}]*x", of_a_guard());
    assert_eq!(costly, PatternError::Costly);
    // The iota is a letter, and also a mark below others, which is none.
    assert!(compile("^\u{345}*\u{3b9}*$", 20, of_a_guard()).is_ok());
    for elsewhere in [
        r"(\w)\1",
        "a++b",
        "(?>a)b",
        "(?=a)",
        "(a)?(?(1)b)",
        r"(?a)\Bx",
    ] {
        let refused = refused(elsewhere, Flags::NONE);
        assert_eq!(refused.to_string(), "not a valid regex", "{elsewhere}");
    }
}

#[test]
fn escaped_controls_and_character_limits_match_their_literal_values() {
    let pattern = compile(r"\A\a[\b]\t\n\v\f\r\\\377\U0010ffff\Z", 64, Flags::NONE)
        .expect("control and numeric escapes");
    assert!(pattern.is_match("\x07\x08\t\n\x0b\x0c\r\\\u{ff}\u{10ffff}"));
}

#[test]
fn repeating_an_enabled_flag_keeps_it_enabled() {
    let pattern = compile("(?i:a)b", 16, Flags::IGNORE_CASE).expect("nested case folding");
    assert!(pattern.is_match("AB"));
    assert_eq!(of_a_guard() | Flags::IGNORE_CASE, of_a_guard());
}

#[test]
fn groups_inheriting_case_folding_need_no_second_flag() {
    let pattern = Pattern::read("(?i:^)", Flags::IGNORE_CASE).expect("a scoped anchor");
    let spelling = super::spell::spell(&pattern.parts, pattern.flags).expect("an anchor");
    assert_eq!(spelling, r"(?i:(?:\A))");
}

#[test]
fn group_widths_include_each_branch_and_the_reference_to_it() {
    let pattern = Pattern::read(r"(ab|cde)(\1{3,4}z)", Flags::NONE).expect("two groups");
    assert_eq!(
        pattern.groups,
        [
            None,
            Some(Width {
                low: 2.0,
                high: 3.0
            }),
            Some(Width {
                low: 7.0,
                high: 13.0
            }),
        ]
    );
}

#[test]
fn a_failure_can_be_factored_out_but_a_nested_expression_cannot() {
    assert!(Part::Failure.is_same(&Part::Failure));
    let atomic = Part::Atomic(vec![Part::Any]);
    assert!(!atomic.is_same(&atomic));
}

#[test]
fn overlapping_single_character_alternatives_form_one_ordered_set() {
    let pattern = Pattern::read("x[ab]|xa|x[bc]", Flags::NONE).expect("a common prefix");
    let items = "abc"
        .chars()
        .map(|c| Item::Range(c.into(), c.into()))
        .collect();
    assert_eq!(
        pattern.parts,
        [Part::Literal('x'.into()), Part::In { not: false, items }]
    );
}

#[test]
fn singleton_sets_reduce_to_a_literal_even_with_duplicates() {
    let pattern = Pattern::read("[xx][^y-y][z]", Flags::NONE).expect("three singleton sets");
    assert!(matches!(
        pattern.parts.as_slice(),
        [Part::Literal(x), Part::NotLiteral(y), Part::Literal(z)]
            if (*x, *y, *z) == (u32::from('x'), u32::from('y'), u32::from('z'))
    ));
}

#[test]
fn both_conditional_branches_use_one_level_of_nesting() {
    for (before, after) in [("()(?(1)", "|b)"), ("()(?(1)b|", ")")] {
        let branch = |depth| {
            format!(
                "{before}{}a{}{after}",
                "(?:".repeat(depth),
                ")".repeat(depth)
            )
        };
        assert!(Pattern::read(&branch(249), Flags::NONE).is_ok());
        assert!(matches!(
            Pattern::read(&branch(250), Flags::NONE),
            Err(Mistake::Syntax(why)) if why == "nested too deeply"
        ));
    }
}

/// However deep it is nested, the thread that asks survives.
#[test]
fn deep_patterns_are_judged() {
    for depth in [100, 124, 1000, 100_000] {
        for (open, close) in [("(", ")"), ("(?:", ")*"), ("(?=", ")"), ("(?(1)", ")")] {
            let pattern = format!("{}{}", open.repeat(depth), close.repeat(depth));
            let _ = compile(&pattern, usize::MAX, Flags::NONE);
        }
    }
    let deep = format!("{}a{}", "(".repeat(127), ")".repeat(127));
    assert!(compile(&deep, 256, Flags::NONE).is_ok());
}

#[test]
fn a_prompt_is_at_the_end_of_the_screen() {
    let many = "\u{fc}".repeat(MAX_SEARCHED_CHARS);
    let fewer = "\u{fc}".repeat(MAX_SEARCHED_CHARS - 1);
    for (pattern, screen, found) in [
        ("READY", "one\nready".to_owned(), true),
        ("^ready$", "one\nready\ntwo".to_owned(), true),
        ("^$", String::new(), true),
        ("\u{e9}", format!("\u{e9}{fewer}"), true),
        ("\u{e9}", format!("\u{e9}{many}"), false),
        ("^\u{fc}", format!("\u{e9}{many}"), false),
        ("^\u{fc}", format!("\n{many}"), true),
        ("^$|B", format!("{}b", "a".repeat(20_000)), true),
    ] {
        let guard = compile(pattern, 200, of_a_guard()).expect(pattern);
        assert_eq!(is_at_the_end_of(&guard, &screen), found, "{pattern:?}");
    }
}

const MATCHES: &[(&str, &str, &str, bool)] = &[
    (r"a$\Z", "", "a\n", false),
    (r"a$\Z", "", "a", true),
    (r"é\Bé", "", "éé", true),
    ("a{foo}", "", "a{foo}", true),
    ("a{,2}b", "", "aab", true),
    ("^a{,2}b", "", "aaab", false),
    ("x{", "", "x{", true),
    (r"\$ $", "", "a$ \n", true),
    (r"\$ $", "", "a$ \n\n", false),
    (r"\$ \Z", "", "a$ \n", false),
    ("^b", "", "a\nb", false),
    ("^b", "im", "a\nB", true),
    (r"\Ab", "im", "a\nb", false),
    ("a$", "im", "A\nb", true),
    ("(?m)a$", "", "a\nb", true),
    ("a.b", "", "a\nb", false),
    ("a.b", "", "a\rb", true),
    ("(?s)a.b", "", "a\nb", true),
    ("(?s:a.)b.c", "", "a\nb\nc", false),
    (r"^\s$", "", "\u{1c}", true),
    (r"^\S$", "", "\u{1c}", false),
    (r"^[\s]$", "", "\u{1f}", true),
    (r"^[\S]$", "", "\u{1f}", false),
    (r"(?a)^\s$", "", "\u{1c}", false),
    (r"(?a)^\s$", "", "\u{b}", true),
    (r"^\s$", "", "\u{2003}", true),
    (r"(?a)^\s$", "", "\u{2003}", false),
    (r"^\s$", "", "\u{85}", true),
    (r"^\d$", "", "\u{663}", true),
    (r"(?a)^\d$", "", "\u{663}", false),
    (r"^\d$", "", "\u{b2}", false),
    (r"^\w$", "", "\u{b2}", true),
    (r"^\w$", "", "\u{301}", false),
    (r"^[^\W]$", "", "\u{e9}", true),
    (r"(?a)^\w$", "", "\u{e9}", false),
    (r"(?a)^\W$", "", "\u{e9}", true),
    (r"^\w$", "", "\u{203f}", false),
    ("[[a]b", "", "[b", true),
    ("[[a]b", "", "ab", true),
    ("^[a&&b]$", "", "&", true),
    ("^[a~~b]$", "", "~", true),
    ("^[]a]$", "", "]", true),
    ("^[^]a]$", "", "b", true),
    (r"^[a\-]$", "", "-", true),
    ("^[^a]$", "im", "A", false),
    ("^[^a-c]$", "im", "B", false),
    ("(?i:a)b", "", "AB", false),
    ("(?i:a)b", "", "Ab", true),
    ("(?i)a(?-i:b)", "", "AB", false),
    ("(?i)a(?-i:b)", "", "Ab", true),
    (r"(?i)a(?-i:b|\D)c", "", "A\nC", true),
    (r"\<a\>", "", "<a>", true),
    (r"\x41\u0042\101", "", "ABA", true),
    (r"[\ud800-\udfff]", "", "a", false),
    (r"[^\ud800]", "", "\n", true),
    (r"\ud800", "", "a", false),
    (r"[\ud7ff-\ue000]", "", "\u{e000}", true),
    ("(?x) a b # c", "", "ab", true),
    (r"(?x)a\ b", "", "a b", true),
    ("(?!)|b", "", "b", true),
    ("(?!)", "", "b", false),
    ("(?:a|b|[cd])e", "", "de", true),
    ("(?:ab|ac)$", "", "xac\n", true),
    ("(?:a$|b)", "", "a\n", true),
    (r"\bfoo\b", "", "a foo b", true),
    (r"(?a)\bfoo\b", "", "\u{e9}foo", true),
    (r"\bfoo\b", "", "\u{e9}foo", false),
    ("a{2}", "", "a", false),
    ("^a{2,}$", "", "aaa", true),
    ("^a{2,3}?$", "", "aaaa", false),
    ("^a??$", "", "", true),
    ("^(?P<x>a|b)+$", "", "abba", true),
    (r"\0", "", "\u{0}", true),
    (r"[\b]", "", "\u{8}", true),
    (r"\a\f\v", "", "\u{7}\u{c}\u{b}", true),
    (r"^\D$", "", "\n", true),
    (r"^[^\d]$", "", "7", false),
    (r"^[\Da]$", "", "7", false),
    ("a#b", "", "a#b", true),
    ("k", "im", "\u{212a}", true),
    ("s", "im", "\u{17f}", true),
];

/// Where the engine spells or takes something in another way than Python.
/// `CPython` 3.13 said what is found.
#[test]
fn patterns_find_what_python_finds() {
    for &(pattern, flags, text, found) in MATCHES {
        let flags = if flags == "im" {
            of_a_guard()
        } else {
            Flags::NONE
        };
        let compiled = compile(pattern, 256, flags);
        let compiled = compiled.unwrap_or_else(|error| panic!("{pattern:?}: {error:?}"));
        assert_eq!(compiled.is_match(text), found, "{pattern:?} in {text:?}");
    }
}

/// Something with the look of a pattern.
fn any_pattern() -> impl Strategy<Value = String> {
    let piece = prop::sample::select(vec![
        "a", "(", ")", "(?:", "(?i)", "(?P<n>", "(?>", "[", "]", "^", "-", "{", "2,3}", "*", "+",
        "?", "|", ".", "$", "\\", "\\w", "\\1", "\\x4", "\\N{", "\n", "\u{e9}", "#",
    ]);
    let pieces = prop::collection::vec(piece, 0..40).prop_map(|all| all.concat());
    prop_oneof![pieces, any::<String>()]
}

proptest! {
    /// Every text is judged, and what is taken is something for the engine.
    #[test]
    fn every_pattern_is_judged(pattern in any_pattern(), text in any::<String>()) {
        match compile(&pattern, 256, of_a_guard()) {
            Ok(compiled) => drop(is_at_the_end_of(&compiled, &text)),
            Err(PatternError::Invalid(why)) => prop_assert!(!why.is_empty()),
            Err(_) => {}
        }
    }
}
