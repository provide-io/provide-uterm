// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the `ansi` converters.

use proptest::prelude::*;
use provide_uterm::ansi::*;

/// Text dense in the characters the dialects and SGR scanner react to.
fn tokenish() -> impl Strategy<Value = String> {
    prop_oneof!["(\x1b\\[|[{}FBPT|~+;m0-9a-z \n-]){0,48}", any::<String>()]
}

proptest! {
    #[test]
    fn converters_accept_any_text(text in tokenish(), palette in any::<[u8; 16]>()) {
        let _ = normalize_colors(&text);
        let _ = upgrade_to_256(&text, Some(&palette));
        let _ = upgrade_to_truecolor(&text, Some(&palette));
    }

    #[test]
    fn upgrades_are_idempotent(text in tokenish()) {
        let once = upgrade_to_256(&text, None);
        prop_assert_eq!(upgrade_to_256(&once, None), once);
        let once = upgrade_to_truecolor(&text, None);
        prop_assert_eq!(upgrade_to_truecolor(&once, None), once);
    }

    #[test]
    fn text_without_markers_is_unchanged(text in "[^\x1b{|~]{0,64}") {
        prop_assert_eq!(&normalize_colors(&text), &text);
        prop_assert_eq!(&upgrade_to_256(&text, None), &text);
        prop_assert_eq!(&upgrade_to_truecolor(&text, None), &text);
    }

    #[test]
    fn extended_tokens_carry_their_number(n in 0u16..1000) {
        prop_assert_eq!(normalize_colors(&format!("{{F{n}}}")), format!("\x1b[38;5;{n}m"));
        prop_assert_eq!(normalize_colors(&format!("{{B{n}}}")), format!("\x1b[48;5;{n}m"));
    }

    #[test]
    fn palette_tokens_resolve_through_the_palette(n in 0u16..1000, palette in any::<[u8; 16]>()) {
        let color = palette[usize::from(n % 16)];
        let upgraded = upgrade_to_256(&format!("{{P{n}}}"), Some(&palette));
        prop_assert_eq!(&upgraded, &format!("{{F{color}}}"));
        prop_assert_eq!(normalize_colors(&upgraded), format!("\x1b[38;5;{color}m"));
    }
}
