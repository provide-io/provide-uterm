// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Explicit bounds on everything that can be driven by untrusted input.

/// Largest screen text that is matched, extracted from, buffered or saved.
pub const MAX_SCREEN_BYTES: usize = 4 * 1024 * 1024;
/// Largest regex source accepted.
pub const MAX_PATTERN_BYTES: usize = 16 * 1024;
/// Largest compiled regex program.
pub const MAX_REGEX_PROGRAM_BYTES: usize = 4 * 1024 * 1024;
/// Largest `rules.json` accepted.
pub const MAX_RULES_BYTES: usize = 8 * 1024 * 1024;
/// Most patterns a detector compiles, and most prompts or menus in a ruleset.
pub const MAX_PATTERNS: usize = 4096;
/// Most flows in a ruleset, and most steps in a flow.
pub const MAX_FLOW_ITEMS: usize = 1024;
/// Most `kv_extract` field configs applied per screen.
pub const MAX_KV_FIELDS: usize = 256;
/// Largest screen-history capacity.
pub const MAX_BUFFER_SIZE: usize = 10_000;
/// Most screen hashes a saver remembers; the oldest are forgotten first.
pub const MAX_SAVED_HASHES: usize = 65_536;
