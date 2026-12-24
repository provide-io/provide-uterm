// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the keystroke sanitizer.

use proptest::prelude::*;
use provide_uterm::sanitizer::{prepare_keystrokes, sanitize_keystrokes, unescape_keys};

fn allowed(c: char) -> bool {
    c.is_ascii_graphic() || " \t\n\r\x0b\x0c\x03\x1b".contains(c)
}

proptest! {
    #[test]
    fn output_is_allowed_bounded_and_stable(raw in any::<String>(), max in 0usize..64) {
        let once = sanitize_keystrokes(&raw, max);
        prop_assert!(once.len() <= max);
        prop_assert!(once.chars().all(allowed));
        prop_assert_eq!(&sanitize_keystrokes(&once, max), &once);
        prop_assert!(prepare_keystrokes(&raw, max).len() <= max);
    }

    #[test]
    fn text_without_backslashes_is_not_unescaped(raw in r"[^\\]*") {
        prop_assert_eq!(unescape_keys(&raw), raw);
    }

    #[test]
    fn hex_escapes_round_trip(c in 0u8..=255) {
        prop_assert_eq!(unescape_keys(&format!("\\x{c:02x}")), char::from(c).to_string());
    }
}
