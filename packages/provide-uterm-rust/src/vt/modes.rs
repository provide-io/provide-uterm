// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Terminal mode switches, mirroring `pyte.modes`. Private (DEC) modes are
//! shifted left by 5 to keep them apart from the ANSI modes they would
//! otherwise collide with, exactly as pyte stores them.

/// Line Feed/New Line Mode: when set, LF/VT/FF also return the carriage.
pub const LNM: i64 = 20;

/// Insert/Replace Mode: when set, drawn characters push existing ones to the
/// right instead of overwriting them.
pub const IRM: i64 = 4;

/// Text Cursor Enable Mode: cursor visibility.
pub const DECTCEM: i64 = 25 << 5;

/// Screen Mode: screen-wide reverse video.
pub const DECSCNM: i64 = 5 << 5;

/// Origin Mode: cursor addressing relative to the scrolling region.
pub const DECOM: i64 = 6 << 5;

/// Auto Wrap Mode: wrap the cursor at the right margin.
pub const DECAWM: i64 = 7 << 5;

/// Column Mode: 80/132 columns per line.
pub const DECCOLM: i64 = 3 << 5;
