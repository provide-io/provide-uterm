// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic display name, color and initials (Python `_names.py`).

use std::collections::HashSet;
use std::hash::BuildHasher;

use sha2::{Digest, Sha256};

use crate::pycompat::is_py_space;

// Order is load-bearing: the hash indexes into these tables.
pub(super) const ADJECTIVES: [&str; 32] = [
    "red", "blue", "green", "amber", "silver", "coral", "jade", "onyx", "pearl", "ruby", "gold",
    "iron", "copper", "bronze", "crystal", "storm", "frost", "ember", "dusk", "dawn", "ash",
    "moss", "slate", "flint", "cedar", "birch", "maple", "sage", "thorn", "drift", "spark",
    "blaze",
];

pub(super) const ANIMALS: [&str; 33] = [
    "fox", "hawk", "wolf", "otter", "lynx", "crane", "bear", "deer", "eagle", "raven", "heron",
    "viper", "shark", "whale", "tiger", "panther", "falcon", "condor", "bison", "moose", "cobra",
    "gecko", "puma", "osprey", "badger", "ferret", "marten", "jackal", "ibis", "newt", "pike",
    "wren", "tanuki",
];

pub(super) const COLORS: [&str; 12] = [
    "#e74c3c", "#3498db", "#2ecc71", "#9b59b6", "#e67e22", "#1abc9c", "#f39c12", "#e91e63",
    "#00bcd4", "#8bc34a", "#ff5722", "#607d8b",
];

/// The SHA-256 digest, read by [`modulo`] as a big-endian unsigned integer
/// (Python `int(hexdigest, 16)`).
pub(super) fn digest(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

/// The big-endian integer `bytes` modulo a small positive `m`.
pub(super) fn modulo(bytes: &[u8], m: usize) -> usize {
    bytes
        .iter()
        .fold(0, |acc, &b| (acc * 256 + usize::from(b)) % m)
}

/// A deterministic two-word display name, such as `Red Fox`.
#[must_use]
pub fn generate_name(connection_id: &str) -> String {
    let h = digest(connection_id);
    let adjective = ADJECTIVES[modulo(&h, ADJECTIVES.len())];
    // Dropping the last byte is `h >> 8`, so the two words vary independently.
    let animal = ANIMALS[modulo(&h[..31], ANIMALS.len())];
    format!("{} {}", title_word(adjective), title_word(animal))
}

/// A deterministic color hex, skipping colors in `taken`; when all are taken
/// the hash-based default is returned.
#[must_use]
pub fn generate_color<S: BuildHasher>(connection_id: &str, taken: &HashSet<String, S>) -> String {
    let base = modulo(&digest(connection_id), COLORS.len());
    (0..COLORS.len())
        .map(|offset| COLORS[(base + offset) % COLORS.len()])
        .find(|color| !taken.contains(*color))
        .unwrap_or(COLORS[base])
        .to_owned()
}

/// Two-character initials: the first letters of the first two words, else the
/// first two characters, upper-cased.
#[must_use]
pub fn generate_initials(name: &str) -> String {
    let mut words = name.split(is_py_space).filter(|w| !w.is_empty());
    let initials: String = match (words.next(), words.next()) {
        (Some(a), Some(b)) => a.chars().take(1).chain(b.chars().take(1)).collect(),
        _ => name.chars().take(2).collect(),
    };
    initials.to_uppercase()
}

/// Capitalise the first character of an already-lowercase word.
pub(super) fn title_word(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
