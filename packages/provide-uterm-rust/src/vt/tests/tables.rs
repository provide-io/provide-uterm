// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Widths, normalization and the generated tables, held to the reference's
//! own through the corpus (Go `normalize_test.go`, `vt_golden_corpus_test.go`).

use std::collections::BTreeSet;

use serde_json::Value;

use crate::vt::cell_width;
use crate::vt::charsets::Charset;
use crate::vt::graphics::FG_BG_256;
use crate::vt::norm_tables::{CANONICAL_DECOMP, COMPOSITION_PAIRS};
use crate::vt::normalize::nfc_normalize;
use crate::vt::wcwidth::{combining_class, point_width};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/vt/testdata/vt_golden.json"
);

fn corpus() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn ints(value: &Value) -> Vec<i64> {
    let items = value.as_array().unwrap();
    items.iter().map(|v| v.as_i64().unwrap()).collect()
}

fn rows(corpus: &Value, key: &str) -> Vec<Vec<i64>> {
    corpus[key].as_array().unwrap().iter().map(ints).collect()
}

fn index(point: i64) -> usize {
    usize::try_from(point).unwrap()
}

/// The value of every code point, from corpus `[lo, hi, value]` ranges.
fn expand(ranges: &[Vec<i64>], default: i64) -> Vec<i64> {
    let mut values = vec![default; 0x11_0000];
    for range in ranges {
        let (lo, hi) = (index(range[0]), index(range[1]));
        values[lo..=hi].fill(range[2]);
    }
    values
}

#[test]
fn nfc() {
    // Expected values from Python's unicodedata.normalize("NFC", ...).
    for (input, want) in [
        ("", ""),
        ("abc", "abc"),
        ("e\u{301}", "\u{e9}"),
        ("e\u{302}\u{301}", "\u{1ebf}"),
        ("a\u{308}\u{301}", "\u{e4}\u{301}"), // Non-composing acute.
        ("q\u{307}\u{323}", "q\u{323}\u{307}"), // Reordering of marks.
        ("\u{212b}", "\u{c5}"),               // Singleton: angstrom sign.
        ("d\u{307}\u{323}", "\u{1e0d}\u{307}"), // Reorder and recompose.
        ("\u{1100}\u{1161}", "\u{ac00}"),     // Hangul L+V.
        ("\u{1100}\u{1161}\u{11a8}", "\u{ac01}"), // Hangul L+V+T.
        ("\u{ac00}\u{11a8}", "\u{ac01}"),     // Hangul LV+T.
        ("A\u{30a}", "\u{c5}"),
        ("x\u{301}", "x\u{301}"), // No composite exists.
        (" \u{301}", " \u{301}"),
        ("a\u{301}\u{316}", "\u{e1}\u{316}"), // Lower mark trails.
        ("\u{e9}\u{300}", "\u{e9}\u{300}"),
        ("c\u{327}\u{301}", "\u{1e09}"),
    ] {
        assert_eq!(nfc_normalize(input), want, "{input:?}");
        // What is already normalized stays as it is: Go's own cases.
        assert_eq!(nfc_normalize(want), want, "{want:?}");
    }
}

#[test]
fn point_widths() {
    for (point, want) in [
        (0, 0),
        (1, -1),
        (0x1b, -1),
        (0x61, 1),
        (0x2500, 1),    // Box drawing light horizontal.
        (0x4f60, 2),    // CJK.
        (0xff71, 1),    // Halfwidth katakana.
        (0xff21, 2),    // Fullwidth A.
        (0x0301, 0),    // Combining acute.
        (0x200d, 0),    // Zero width joiner.
        (0x10_ffff, 1), // Unassigned tail.
    ] {
        assert_eq!(point_width(point), want, "{point:#x}");
    }
}

#[test]
fn combining_classes() {
    for (point, want) in [
        (0x61, 0),
        (0x0301, 230),
        (0x0327, 202),
        (0x0316, 220),
        (0x200d, 0), // ZWJ is not combining.
    ] {
        assert_eq!(combining_class(point), want, "{point:#x}");
    }
}

#[test]
fn cell_width_is_the_width_of_the_first_character() {
    for (text, want) in [
        ("a", 1),
        ("\u{4e2d}", 2),
        ("\u{4e2d}\u{301}", 2),
        ("\u{301}", 0),
        ("\u{301}a", 0),
        ("\x01", -1),
    ] {
        assert_eq!(cell_width(text), want, "{text:?}");
    }
}

#[test]
fn width_tables_match_the_reference() {
    let corpus = corpus();
    let widths = expand(&rows(&corpus, "wcwidth_ranges"), 1);
    let classes = expand(&rows(&corpus, "combining_classes"), 0);
    for range in rows(&corpus, "combining_ranges") {
        for point in range[0]..=range[1] {
            assert_ne!(classes[index(point)], 0, "{point:#x} has no class");
        }
    }
    for point in 0..=0x10_ffff_u32 {
        assert_eq!(point_width(point), widths[point as usize], "{point:#x}");
        assert_eq!(
            combining_class(point),
            classes[point as usize],
            "{point:#x}"
        );
    }
}

#[test]
fn normalization_tables_match_the_reference() {
    let corpus = corpus();
    let decompositions: BTreeSet<Vec<i64>> = CANONICAL_DECOMP
        .iter()
        .map(|&(point, first, second)| {
            // The corpus marks a singleton with -1.
            let second = if second == 0 { -1 } else { i64::from(second) };
            vec![point.into(), first.into(), second]
        })
        .collect();
    let want: BTreeSet<_> = rows(&corpus, "canonical_decompositions")
        .into_iter()
        .collect();
    assert_eq!(decompositions, want);
    assert_eq!(CANONICAL_DECOMP.len(), want.len());

    let compositions: BTreeSet<Vec<i64>> = COMPOSITION_PAIRS
        .iter()
        .map(|&(a, b, composite)| vec![a.into(), b.into(), composite.into()])
        .collect();
    let want: BTreeSet<_> = rows(&corpus, "composition_pairs").into_iter().collect();
    assert_eq!(compositions, want);
    assert_eq!(COMPOSITION_PAIRS.len(), want.len());
}

/// Binary search needs the tables strictly ascending.
#[test]
fn normalization_tables_are_sorted() {
    assert!(CANONICAL_DECOMP.is_sorted_by(|a, b| a.0 < b.0));
    assert!(COMPOSITION_PAIRS.is_sorted_by(|a, b| (a.0, a.1) < (b.0, b.1)));
}

#[test]
fn palette_and_charsets_match_the_reference() {
    let corpus = corpus();
    assert_eq!(
        serde_json::to_value(&*FG_BG_256).unwrap(),
        corpus["fg_bg_256"]
    );

    let tables = corpus["charset_tables"].as_object().unwrap();
    assert!(!tables.is_empty());
    for (code, want) in tables {
        let charset = Charset::from_code(code).unwrap();
        let table: Vec<i64> = charset.table().iter().map(|&c| c.into()).collect();
        assert_eq!(table, ints(want), "charset {code}");
    }
    let identity: Vec<u16> = (0..256).collect();
    assert_eq!(Charset::Latin1.table()[..], identity[..]);
}
