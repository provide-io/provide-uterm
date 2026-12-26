// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! ANSI rendering: palette quantizers, SGR emitters, screen rows and snapshot
//! state, image frames, and structured text segments.
//!
//! Port of `provide.uterm.render` / the Go `render` package.
//!
//! ```
//! use provide_uterm::render::AnsiBuffer;
//!
//! let mut buffer = AnsiBuffer::new(4, 1);
//! buffer.feed(b"\x1b[31mhi");
//! assert_eq!(buffer.render_lines(4, 1), ["\x1b[0;31mhi\x1b[0m  \x1b[0m"]);
//! ```

mod bmp;
mod buffer;
mod gif;
mod image;
mod packed;
mod palette;
mod resample;
mod rows;
mod segments;
mod sgr;
mod style;
mod terminal_state;
mod tiff;

#[cfg(test)]
mod tests;

pub use self::image::{
    image_to_ansi_frames, render_frame, AnsiFrames, ImageError, DEFAULT_COLS, DEFAULT_ROWS,
    MAX_IMAGE_ALLOC_BYTES, MAX_IMAGE_DIMENSION, MAX_IMAGE_FRAMES, MAX_IMAGE_OUTPUT_CHARS,
    MAX_IMAGE_PIXELS, MAX_RENDER_COLS, MAX_RENDER_ROWS,
};
pub use crate::ansi::Rgb;
pub use buffer::{
    clear_screen, move_to, AnsiBuffer, ANSI_ALT_SCREEN, ANSI_EXIT_ALT, ANSI_HIDE_CURSOR,
    ANSI_RESET, ANSI_SHOW_CURSOR,
};
pub use palette::{nearest_16, nearest_256, xterm_256_palette, Ansi16Entry, ANSI16_PALETTE};
pub use rows::render_screen_lines;
pub use segments::{ansi_to_segments, tokens_to_segments, Segment, SEGMENT_COLOR_NAMES};
pub use sgr::{sgr_16, sgr_256, sgr_truecolor, ColorMode, UnknownColorMode};
pub use style::{bg_code, cell_style, fg_code, style_to_sgr, Style};
pub use terminal_state::{pen_sgr, screen_state_prefix, screen_state_suffix};
