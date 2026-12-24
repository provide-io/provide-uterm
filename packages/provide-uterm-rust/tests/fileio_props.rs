// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the `fileio` content parsers.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

use proptest::prelude::*;
use provide_uterm::fileio::*;

proptest! {
    #[test]
    fn parsers_accept_any_bytes(data in prop::collection::vec(any::<u8>(), 0..512)) {
        let ans = parse_ans(&data).expect("within bounds");
        let back: Vec<u8> = ans.chars().map(|c| u8::try_from(c).expect("latin-1")).collect();
        prop_assert_eq!(back, data.clone());
        if let Ok(text) = parse_txt(&data) {
            prop_assert!(!text.contains('\r'));
            prop_assert_eq!(parse_txt(text.as_bytes()).expect("utf-8"), text);
        }
        let _ = parse_palette(&data);
    }

    #[test]
    fn palettes_round_trip(palette in any::<[u8; 16]>()) {
        let json = serde_json::to_vec(&palette).expect("json");
        prop_assert_eq!(parse_palette(&json).expect("palette"), palette);
    }
}
