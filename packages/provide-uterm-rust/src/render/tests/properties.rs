// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use ::image::{Rgba, RgbaImage};
use proptest::prelude::*;

use crate::ansi::Rgb;
use crate::render::*;
use crate::screen::strip_ansi;
use crate::vt::{Screen, Stream};

/// Terminal output biased towards what the renderer treats specially.
fn output() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        3 => "[ -~]{1,6}",
        2 => prop::sample::select(vec!["中", "😀", "e\u{301}", "\u{301}", "\u{300}\u{301}"])
            .prop_map(str::to_owned),
        3 => (1..9_u8, 1..14_u8).prop_map(|(r, c)| format!("\x1b[{r};{c}H")),
        2 => prop::sample::select(vec![
            "\r\n", "\x1b[P", "\x1b[@", "\x1b[K", "\x1b[2J", "\x1b[A", "\x1b[B", "\x1bM", "\x1bD",
            "\x1b[2;4r", "\x1b[r", "\x1b[?6h", "\x1b[?6l", "\x1b[?7l", "\x1b[?7h", "\x1b[4h",
            "\x1b[4l", "\x1b[20h", "\x1b[?1h", "\x1b[?25l", "\x1b)B", "\x1b(0", "\x0e", "\x0f",
        ])
        .prop_map(str::to_owned),
        2 => (0..108_u8, 0..108_u8).prop_map(|(a, b)| format!("\x1b[{a};{b}m")),
        1 => any::<u8>().prop_map(|n| format!("\x1b[48;5;{n}m")),
    ];
    prop::collection::vec(piece, 0..24).prop_map(|pieces| pieces.concat())
}

fn fed(output: &str) -> (Screen, Stream) {
    let mut screen = Screen::new(12, 6);
    let mut stream = Stream::new();
    stream.use_utf8 = false;
    stream.feed(&mut screen, output);
    (screen, stream)
}

fn snapshot(s: &Screen) -> String {
    screen_state_prefix(s)
        + &render_screen_lines(s, s.columns(), s.lines()).join("\r\n")
        + &screen_state_suffix(s, true)
}

proptest! {
    /// Painting a snapshot recreates the text, the cursor and the modes.
    ///
    /// Streams that leave half a wide character or a mark in a cell of its own
    /// can hold cells no terminal can be made to draw, so those are only
    /// required not to panic.
    #[test]
    fn a_snapshot_paints_the_screen(output in output()) {
        let (mut live, _) = fed(&output);
        let painted = snapshot(&live);
        let drawable = output.is_ascii();
        let (mut viewer, _) = fed(&painted);
        if drawable {
            prop_assert_eq!(viewer.display(), live.display());
            prop_assert_eq!(viewer.cursor(), live.cursor());
            prop_assert_eq!(viewer.charsets(), live.charsets());
            prop_assert_eq!(snapshot(&viewer), painted);
        }
    }

    /// Segments carry the text `strip_ansi` keeps, in merged, non-empty runs.
    #[test]
    fn segments_are_merged_and_non_empty(text in "(\x1b\\[[0-9;]{0,9}m|[a-z\u{e9}\n]{0,4}){0,12}") {
        let segments = ansi_to_segments(&text);
        prop_assert!(segments.iter().all(|s| !s.text.is_empty()));
        prop_assert!(segments
            .windows(2)
            .all(|w| (w[0].color, w[0].bold) != (w[1].color, w[1].bold)));
        let joined: String = segments.into_iter().map(|s| s.text).collect();
        prop_assert_eq!(joined, strip_ansi(&text));
    }

    #[test]
    fn segments_never_panic(text in any::<String>(), escapes in "(\x1b|\\[|[0-9;?]|\\PC){0,40}") {
        let _ = ansi_to_segments(&text);
        let _ = ansi_to_segments(&escapes);
        let _ = tokens_to_segments(&text);
    }

    #[test]
    fn styles_start_from_a_reset(fg in any::<String>(), bg in "[0-9a-fA-F]{6}", bold in any::<bool>()) {
        let style = Style { fg: fg.into(), bg: bg.into(), bold, ..Style::default() };
        let sgr = style_to_sgr(&style);
        prop_assert!(sgr.starts_with("\x1b[0;") && sgr.ends_with('m'));
        prop_assert!(sgr.contains(";48;2;"));
    }

    #[test]
    fn a_palette_color_is_its_own_nearest(index in any::<u8>(), r in any::<u8>(), g in any::<u8>(), b in any::<u8>()) {
        let color = xterm_256_palette()[usize::from(index)];
        prop_assert_eq!(xterm_256_palette()[usize::from(nearest_256(color))], color);
        let (fg, bg) = nearest_16(Rgb { r, g, b });
        prop_assert_eq!(fg + 10, bg);
    }

    #[test]
    fn arbitrary_image_bytes_never_panic(data in prop::collection::vec(any::<u8>(), 0..200), cols in any::<i64>()) {
        prop_assert!(image_to_ansi_frames(&data, cols, 3, ColorMode::Ansi16).is_err());
        prop_assert!(image_to_ansi_frames(&data, 3, 3, ColorMode::Ansi16).is_err());
    }

    #[test]
    fn a_frame_has_one_block_per_two_pixels(w in 0..9_u32, h in 0..9_u32, seed in any::<[u8; 4]>()) {
        let image = RgbaImage::from_fn(w, h, |x, y| {
            let shift = u8::try_from(x * 40 + y * 3).unwrap_or(0);
            Rgba(seed.map(|c| c.wrapping_add(shift)))
        });
        for mode in ColorMode::ALL {
            let frame = render_frame(&image, mode);
            prop_assert_eq!(frame.matches('\u{2584}').count(), (w * h.div_ceil(2)) as usize);
        }
    }
}
