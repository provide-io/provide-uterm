// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the `colors` downgrade.

use proptest::prelude::*;
use provide_uterm::colors::*;

/// SGR sequences whose parameters are dense in truecolor fragments.
fn sgr_text() -> impl Strategy<Value = String> {
    let param = prop_oneof![
        Just("38".to_owned()),
        Just("48".to_owned()),
        Just("2".to_owned()),
        Just(String::new()),
        "[0-9]{1,22}",
    ];
    let sequence =
        prop::collection::vec(param, 0..12).prop_map(|p| format!("\x1b[{}m", p.join(";")));
    prop::collection::vec(prop_oneof![sequence, ".{0,4}"], 0..6).prop_map(|v| v.concat())
}

proptest! {
    #[test]
    fn any_bytes_are_accepted(data in prop::collection::vec(any::<u8>(), 0..256)) {
        for mode in [ColorMode::Passthrough, ColorMode::Mode256, ColorMode::Mode16] {
            let _ = apply_color_mode_bytes(&data, mode);
        }
        prop_assert_eq!(&*apply_color_mode_bytes(&data, ColorMode::Passthrough), &data[..]);
    }

    #[test]
    fn downgrades_are_idempotent(text in sgr_text()) {
        let once = downgrade_to_256(&text);
        prop_assert_eq!(downgrade_to_256(&once), once);
        let once = downgrade_to_16(&text);
        prop_assert_eq!(downgrade_to_16(&once), once);
    }

    #[test]
    fn bytes_and_text_paths_agree(text in sgr_text()) {
        for mode in [ColorMode::Mode256, ColorMode::Mode16] {
            let from_bytes = apply_color_mode_bytes(text.as_bytes(), mode);
            let from_text = apply_color_mode(&text, mode);
            prop_assert_eq!(&*from_bytes, from_text.as_bytes());
        }
    }

    #[test]
    fn any_parameter_list_and_triple_is_accepted(
        params in ".{0,64}", r in any::<i64>(), g in any::<i64>(), b in any::<i64>()
    ) {
        let _ = rewrite_params(&params, ColorMode::Mode256);
        prop_assert!(rgb_to_16_index(r, g, b) < 16);
        prop_assert!(rgb_to_256(r, g, b) >= 16);
    }

    /// The reference quantizes to evenly spaced levels (multiples of 51), so
    /// those triples name their cube entry exactly. (xterm's own cube levels,
    /// as `color256_to_rgb` returns them, do not round-trip.)
    #[test]
    fn even_levels_name_their_cube_entry(r in 0u8..6, g in 0u8..6, b in 0u8..6) {
        prop_assume!(!(r == g && g == b));
        let got = rgb_to_256(i64::from(r) * 51, i64::from(g) * 51, i64::from(b) * 51);
        prop_assert_eq!(got, 16 + 36 * r + 6 * g + b);
    }
}
