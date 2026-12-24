// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Input-type heuristics.

const ANY_KEY: [&str; 7] = [
    "press any key",
    "press a key",
    "hit any key",
    "strike any key",
    "<more>",
    "[more]",
    "-- more --",
];
const SINGLE_KEY: [&str; 9] = [
    "(y/n)",
    "(yes/no)",
    "continue?",
    "quit?",
    "abort?",
    "retry?",
    "[y/n]",
    "(q)uit",
    "(a)bort",
];

/// Guess `"any_key"`, `"single_key"` or `"multi_key"` (the default) from
/// prompt text.
#[must_use]
pub fn auto_detect_input_type(screen: &str) -> &'static str {
    let lower = screen.to_lowercase();
    let has = |phrases: &[&str]| phrases.iter().any(|p| lower.contains(p));
    if has(&ANY_KEY) {
        "any_key"
    } else if has(&SINGLE_KEY) {
        "single_key"
    } else {
        "multi_key"
    }
}
