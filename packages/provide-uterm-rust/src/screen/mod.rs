// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Screen parsing utilities for BBS terminals.
//!
//! Port of `provide.uterm.screen` / the Go `screen` package: ANSI stripping,
//! bare-SGR cleanup, CP437 and UTF-8 decoding, and screen scraping.

mod cp437;
mod extract;
pub(crate) mod pytext;
mod text;
mod utf8;

pub use cp437::{decode_cp437, encode_cp437};
pub use extract::{
    extract_key_value_pairs, extract_menu_options, extract_numbered_list, ExtractError, MenuOption,
    NumberedItem, BACKTRACK_LIMIT, MAX_KEY_VALUE_PATTERNS, MAX_PATTERN_BYTES,
    MAX_SCRAPE_INPUT_BYTES,
};
pub use text::{
    clean_screen_for_display, extract_action_tags, normalize_terminal_text,
    split_incomplete_escape, strip_ansi, DEFAULT_MAX_ACTION_TAGS, DEFAULT_MAX_SCREEN_LINES,
    MAX_ESCAPE_CARRY,
};
pub use utf8::{decode_utf8, Utf8Decoder};
