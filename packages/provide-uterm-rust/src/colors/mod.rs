// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Color downgrade: truecolor SGR to 256-color or 16-color.
//!
//! The downgrade counterparts of [`crate::ansi::upgrade_to_256`] and
//! [`crate::ansi::upgrade_to_truecolor`]. Port of `provide.uterm.colors` /
//! the Go `colors` package.

mod mode;
mod rgb;
mod sgr;

pub use mode::{apply_color_mode, apply_color_mode_bytes, ColorMode, UnknownColorMode};
pub use rgb::{rgb_to_16_index, rgb_to_256};
pub use sgr::{downgrade_to_16, downgrade_to_256, rewrite_params, SGR_PATTERN};
