// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of `extract_test.go`.

use super::*;

fn menu(input: &str, pattern: Option<&str>) -> Vec<(String, String)> {
    extract_menu_options(input, pattern)
        .expect("within bounds")
        .into_iter()
        .map(|o| (o.key, o.description))
        .collect()
}

fn numbered(input: &str, pattern: Option<&str>) -> Vec<(String, String)> {
    extract_numbered_list(input, pattern)
        .expect("within bounds")
        .into_iter()
        .map(|o| (o.number, o.description))
        .collect()
}

fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|&(a, b)| (a.to_owned(), b.to_owned()))
        .collect()
}

type Case<'a> = (&'a str, &'a [(&'a str, &'a str)]);

#[test]
fn menu_default() {
    let cases: &[Case<'_>] = &[
        (
            "<A> Option One  <B> Option Two",
            &[("A", "Option One"), ("B", "Option Two")],
        ),
        (
            "[X] Exit  [C] Continue",
            &[("X", "Exit"), ("C", "Continue")],
        ),
        ("(Q) Quit  (S) Save", &[("Q", "Quit"), ("S", "Save")]),
        (
            "[X] Exit  (C) Continue",
            &[("X", "Exit"), ("C", "Continue")],
        ),
        ("<A> Alpha <B> Beta", &[("A", "Alpha"), ("B", "Beta")]),
        ("", &[]),
        ("<1> First", &[("1", "First")]),
        ("<Q> First\n<Q> Second", &[("Q", "First"), ("Q", "Second")]),
        ("<A>   <B> real option", &[("B", "real option")]),
        ("<A> \t <B> tab-desc", &[("B", "tab-desc")]),
        ("<A> Alpha\nMore", &[]),
        ("<A> Alpha\n<B> Beta", &[("A", "Alpha"), ("B", "Beta")]),
        ("<A> Alpha\n", &[("A", "Alpha")]),
        ("<A] Weird stuff", &[("A", "Weird stuff")]),
        (
            "<A> Opt)ion] x <B> Two",
            &[("A", "Opt)ion] x"), ("B", "Two")],
        ),
        ("<a> nope", &[]),
        ("<AX nope", &[]),
        ("<A>nope", &[]),
        ("text <", &[]),
        ("<A", &[]),
        ("<A>   ", &[]),
        ("<A> \n<B> x", &[("B", "x")]),
    ];
    for &(input, want) in cases {
        assert_eq!(menu(input, None), owned(want), "{input:?}");
    }
}

#[test]
fn menu_custom() {
    assert_eq!(
        menu("1: First option\n2: Second option", Some(r"(\d+): (.+)")),
        owned(&[("1", "First option"), ("2", "Second option")])
    );
    assert_eq!(menu("anything", Some(r"(invalid(?P<bad>")).len(), 0);
    assert_eq!(menu("1: First", Some(r"(\d+): .+")).len(), 0);
    assert_eq!(
        menu("1:  \n2: real", Some(r"(\d+): (\w*)")),
        owned(&[("2", "real")])
    );
}

#[test]
fn numbered_default() {
    let cases: &[Case<'_>] = &[
        (
            "1. Alpha\n2. Beta\n3. Gamma",
            &[("1", "Alpha"), ("2", "Beta"), ("3", "Gamma")],
        ),
        ("1) First\n2) Second", &[("1", "First"), ("2", "Second")]),
        ("no list here", &[]),
        ("", &[]),
        ("  3)   spaced   ", &[("3", "spaced")]),
        ("1.    \n2. real item", &[("2", "real item")]),
        ("1. \n2. ok", &[("2", "ok")]),
        (
            "1. Item\n2.\n3. Another",
            &[("1", "Item"), ("3", "Another")],
        ),
        (
            "1.  Description with trailing spaces   \n2. Another",
            &[("1", "Description with trailing spaces"), ("2", "Another")],
        ),
        ("12x. foo\n4. ok", &[("4", "ok")]),
        ("12\n1. ok", &[("1", "ok")]),
        ("1.x\n2. ok", &[("2", "ok")]),
        ("5.\x0c6. formfeed-split", &[("6", "formfeed-split")]),
    ];
    for &(input, want) in cases {
        assert_eq!(numbered(input, None), owned(want), "{input:?}");
    }
}

#[test]
fn numbered_custom() {
    assert_eq!(
        numbered(
            "  Item 1 - description\n  Item 2 - other",
            Some(r"Item (\d+) - (.+)")
        ),
        owned(&[("1", "description"), ("2", "other")])
    );
    assert_eq!(numbered("1. test", Some(r"(invalid(?P<bad>")).len(), 0);
    assert_eq!(numbered("1. test", Some(r"(\d+)\. .+")).len(), 0);
    assert_eq!(
        numbered("1:  \n2: real", Some(r"(\d+): (\s*\w*)")),
        owned(&[("2", "real")])
    );
    assert_eq!(
        numbered("nope\n1. yes", Some(r"^(\d+)\. (.+)$")),
        owned(&[("1", "yes")])
    );
}

#[test]
fn key_values() {
    let get = |screen, patterns: &[(&str, &str)]| {
        extract_key_value_pairs(screen, patterns).expect("within bounds")
    };
    assert_eq!(
        get(
            "Credits: 5,000  Sector: 42",
            &[
                ("credits", r"Credits:\s*([\d,]+)"),
                ("sector", r"Sector:\s*(\d+)")
            ]
        ),
        owned(&[("credits", "5,000"), ("sector", "42")])
    );
    assert_eq!(get("nothing here", &[("foo", r"foo:\s*(\w+)")]).len(), 0);
    assert_eq!(
        get("CREDITS: 100", &[("credits", r"credits:\s*(\d+)")]),
        owned(&[("credits", "100")])
    );
    assert_eq!(
        get(
            "Credits: 50  Health: not-found",
            &[
                ("credits", r"Credits:\s*(\d+)"),
                ("health", r"Health:\s*(\d+)")
            ]
        ),
        owned(&[("credits", "50")])
    );
    assert_eq!(get("anything here", &[]).len(), 0);
    assert_eq!(
        get(
            "Credits: 100",
            &[
                ("invalid", r"(bad(?P<invalid>"),
                ("valid", r"Credits:\s*(\d+)")
            ]
        ),
        owned(&[("valid", "100")])
    );
    assert_eq!(get("Credits: 100", &[("credits", "Credits")]).len(), 0);
}

#[test]
fn key_values_keep_the_given_order() {
    let patterns = [("z", r"z=(\d)"), ("a", r"a=(\d)"), ("z", r"y=(\d)")];
    let got = extract_key_value_pairs("a=1 z=2 y=3", &patterns).expect("within bounds");
    assert_eq!(got, owned(&[("z", "3"), ("a", "1")]));
}

#[test]
fn bounds_are_typed_errors() {
    let big = "x".repeat(MAX_SCRAPE_INPUT_BYTES + 1);
    let too_large = ExtractError::InputTooLarge(big.len());
    assert_eq!(extract_menu_options(&big, None), Err(too_large.clone()));
    assert_eq!(extract_numbered_list(&big, None), Err(too_large.clone()));
    assert_eq!(extract_key_value_pairs(&big, &[]), Err(too_large));

    let pattern = "a".repeat(MAX_PATTERN_BYTES + 1);
    let too_long = ExtractError::PatternTooLarge(pattern.len());
    assert_eq!(
        extract_menu_options("a", Some(&pattern)),
        Err(too_long.clone())
    );
    assert_eq!(
        extract_numbered_list("a", Some(&pattern)),
        Err(too_long.clone())
    );
    assert_eq!(
        extract_key_value_pairs("a", &[("f", &pattern)]),
        Err(too_long)
    );

    let many = vec![("f", "(a)"); MAX_KEY_VALUE_PATTERNS + 1];
    assert_eq!(
        extract_key_value_pairs("a", &many),
        Err(ExtractError::TooManyPatterns(many.len()))
    );
}

#[test]
fn catastrophic_backtracking_is_cut_off() {
    // The back-reference forces the backtracking engine.
    let pattern = r"(a|a)*\1(b)";
    let input = "a".repeat(64);
    let limited = |r: Result<_, ExtractError>| matches!(r, Err(ExtractError::MatchLimit(_)));
    assert!(limited(
        extract_menu_options(&input, Some(pattern)).map(drop)
    ));
    assert!(limited(
        extract_numbered_list(&input, Some(pattern)).map(drop)
    ));
    assert!(limited(
        extract_key_value_pairs(&input, &[("f", pattern)]).map(drop)
    ));
}

/// A marker followed by a long run of blanks was cubic in the length of the
/// run; these finish only if the scan is linear.
#[test]
fn default_menu_scan_is_linear() {
    let blanks = " ".repeat(200_000);
    assert_eq!(menu(&format!("<A>{blanks}x\ny"), None).len(), 0);
    assert_eq!(menu(&format!("<A>{blanks}x"), None), owned(&[("A", "x")]));
    assert_eq!(menu(&format!("<A>{blanks}"), None).len(), 0);
    assert_eq!(menu(&format!("<A> x{blanks}y\nz"), None).len(), 0);
    assert_eq!(menu(&"<A> ".repeat(50_000), None).len(), 0);
}
