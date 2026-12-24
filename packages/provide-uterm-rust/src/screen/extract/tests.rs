// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of `extract_test.go`.

use super::*;

fn menu(input: &str, pattern: Option<&str>) -> Vec<(String, String)> {
    extract_menu_options(input, pattern)
        .into_iter()
        .map(|o| (o.key, o.description))
        .collect()
}

fn numbered(input: &str, pattern: Option<&str>) -> Vec<(String, String)> {
    extract_numbered_list(input, pattern)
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
    assert!(menu("anything", Some(r"(invalid(?P<bad>")).is_empty());
    assert!(menu("1: First", Some(r"(\d+): .+")).is_empty());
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
    assert!(numbered("1. test", Some(r"(invalid(?P<bad>")).is_empty());
    assert!(numbered("1. test", Some(r"(\d+)\. .+")).is_empty());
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
        extract_key_value_pairs(screen, patterns)
            .into_iter()
            .collect::<Vec<_>>()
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
    assert!(get("nothing here", &[("foo", r"foo:\s*(\w+)")]).is_empty());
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
    assert!(get("anything here", &[]).is_empty());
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
    assert!(get("Credits: 100", &[("credits", "Credits")]).is_empty());
}
