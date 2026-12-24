// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Escape stripping, chunk carry, decoding and the simple scrapers.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::screen::*;

fuzz_target!(|input: (usize, &[u8])| {
    let (cut, data) = input;
    let text = decode_utf8(data);
    let _ = normalize_terminal_text(&text);
    let (complete, carry) = split_incomplete_escape(&text, cut);
    assert_eq!(complete.len() + carry.len(), text.len());
    let _ = extract_action_tags(&text, DEFAULT_MAX_ACTION_TAGS);
    let _ = clean_screen_for_display(&text, DEFAULT_MAX_SCREEN_LINES);
    assert_eq!(encode_cp437(&decode_cp437(data)), data);

    let (head, tail) = data.split_at(cut % (data.len() + 1));
    let mut decoder = Utf8Decoder::default();
    let mut streamed = decoder.decode(head);
    streamed += &decoder.decode(tail);
    streamed += &decoder.decode(b"|");
    assert_eq!(streamed, decode_utf8(&[data, b"|"].concat()));
});
