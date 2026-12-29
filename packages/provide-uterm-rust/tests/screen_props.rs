// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the `screen` codecs and parsers.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use proptest::prelude::*;
use provide_uterm::screen::*;

/// Text dense in the characters the scanners react to.
fn screenish() -> impl Strategy<Value = String> {
    prop_oneof![
        "([\x1b\\[\\]()<>;m.0-9A-Za-z \t\r\n\x0c\x1c-]){0,64}",
        any::<String>()
    ]
}

/// Complete escape sequences between runs of text that cannot be mistaken for
/// a bare SGR fragment (no `m`).
fn well_formed() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        "\x1b\\[[0-9;]{0,8}[@-~]",
        "\x1b[@-Z\\\\-_]",
        "[a-ln-z0-9 \r\n;<>]{0,8}",
    ];
    prop::collection::vec(piece, 0..8).prop_map(|v| v.concat())
}

/// Cuts `data` at the given fractions.
fn split_at_cuts<'a>(data: &'a [u8], cuts: &[prop::sample::Index]) -> Vec<&'a [u8]> {
    let mut at: Vec<usize> = cuts.iter().map(|c| c.index(data.len() + 1)).collect();
    at.sort_unstable();
    at.push(data.len());
    let mut start = 0;
    at.iter()
        .map(|&end| {
            let part = &data[start..end];
            start = end;
            part
        })
        .collect()
}

proptest! {
    #[test]
    fn cp437_round_trips_bytes(data in prop::collection::vec(any::<u8>(), 0..256)) {
        prop_assert_eq!(encode_cp437(&decode_cp437(&data)), data);
    }

    #[test]
    fn cp437_encoding_is_stable(text in any::<String>()) {
        let encoded = encode_cp437(&text);
        prop_assert_eq!(encoded.len(), text.chars().count());
        prop_assert_eq!(encode_cp437(&decode_cp437(&encoded)), encoded);
    }

    #[test]
    fn utf8_decoding_ignores_chunking(
        mut data in prop::collection::vec(any::<u8>(), 0..64),
        cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..6),
    ) {
        // A final ASCII byte ends any sequence still held.
        data.push(b'|');
        let mut decoder = Utf8Decoder::default();
        let got: String = split_at_cuts(&data, &cuts)
            .into_iter()
            .map(|part| decoder.decode(part))
            .collect();
        prop_assert_eq!(got, decode_utf8(&data));
    }

    #[test]
    fn parsers_accept_any_text(text in screenish(), max in any::<i64>(), carry in any::<usize>()) {
        let _ = normalize_terminal_text(&text);
        let (complete, held) = split_incomplete_escape(&text, carry);
        prop_assert_eq!(format!("{complete}{held}"), text.clone());
        prop_assert!(extract_action_tags(&text, max).len() <= text.len());
        let _ = clean_screen_for_display(&text, max);
        let _ = extract_menu_options(&text, None).expect("within bounds");
        let _ = extract_numbered_list(&text, None).expect("within bounds");
    }

    /// Any pattern yields a value or a typed error.
    #[test]
    fn custom_patterns_never_panic(
        text in screenish(),
        pattern in "([()\\[\\]{}*+?|^$.\\\\<>=!:a-z0-9 -]){0,24}",
    ) {
        let _ = extract_menu_options(&text, Some(&pattern));
        let _ = extract_numbered_list(&text, Some(&pattern));
        let _ = extract_key_value_pairs(&text, &[("field", &pattern)]);
    }

    #[test]
    fn normalizing_well_formed_text_is_idempotent(text in well_formed()) {
        let once = normalize_terminal_text(&text);
        prop_assert_eq!(normalize_terminal_text(&once), once);
    }

    /// Stripping chunk by chunk with the carry equals stripping the whole.
    #[test]
    fn carried_stripping_ignores_chunking(
        text in "((\x1b\\[[0-9;]{0,6}[@-~])|[a-ln-z ]){0,12}",
        cut in any::<prop::sample::Index>(),
    ) {
        let (head, tail) = text.split_at(cut.index(text.len() + 1));
        let (complete, carry) = split_incomplete_escape(head, MAX_ESCAPE_CARRY);
        let got = strip_ansi(complete) + &strip_ansi(&format!("{carry}{tail}"));
        prop_assert_eq!(got, strip_ansi(&text));
    }
}

/// Normalizing is *not* idempotent in general, here or in the reference:
/// removing an inner sequence can assemble a new one.
#[test]
fn normalizing_hostile_text_can_expose_another_sequence() {
    let once = normalize_terminal_text("\x1b\x1b[m[1mx");
    assert_eq!(once, "\x1b[1mx");
    assert_eq!(normalize_terminal_text(&once), "x");
}
