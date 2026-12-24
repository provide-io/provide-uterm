// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! NFC normalization, used when a combining character is drawn onto an
//! existing cell (pyte calls `unicodedata.normalize("NFC", ...)`).
//!
//! Self-contained over the generated decomposition and composition tables, so
//! its Unicode version is the reference's rather than a crate's.

use super::norm_tables::{CANONICAL_DECOMP, COMPOSITION_PAIRS};
use super::wcwidth::combining_class;

// Hangul syllable composition constants (Unicode chapter 3.12).
const HANGUL_S_BASE: u32 = 0xAC00;
const HANGUL_L_BASE: u32 = 0x1100;
const HANGUL_V_BASE: u32 = 0x1161;
const HANGUL_T_BASE: u32 = 0x11A7;
const HANGUL_L_COUNT: u32 = 19;
const HANGUL_V_COUNT: u32 = 21;
const HANGUL_T_COUNT: u32 = 28;
const HANGUL_N_COUNT: u32 = HANGUL_V_COUNT * HANGUL_T_COUNT;
const HANGUL_S_COUNT: u32 = HANGUL_L_COUNT * HANGUL_N_COUNT;

fn is_hangul_syllable(point: u32) -> bool {
    (HANGUL_S_BASE..HANGUL_S_BASE + HANGUL_S_COUNT).contains(&point)
}

/// Appends the full canonical decomposition of `point`.
fn decompose(out: &mut Vec<u32>, point: u32) {
    if is_hangul_syllable(point) {
        let index = point - HANGUL_S_BASE;
        out.push(HANGUL_L_BASE + index / HANGUL_N_COUNT);
        out.push(HANGUL_V_BASE + (index % HANGUL_N_COUNT) / HANGUL_T_COUNT);
        let trailing = index % HANGUL_T_COUNT;
        if trailing != 0 {
            out.push(HANGUL_T_BASE + trailing);
        }
        return;
    }
    match CANONICAL_DECOMP.binary_search_by_key(&point, |entry| entry.0) {
        Ok(i) => {
            let (_, first, second) = CANONICAL_DECOMP[i];
            decompose(out, first);
            if second != 0 {
                decompose(out, second);
            }
        }
        Err(_) => out.push(point),
    }
}

/// Sorts runs of non-starters by combining class with a stable insertion pass
/// (the canonical ordering algorithm).
fn canonical_order(points: &mut [u32]) {
    for i in 1..points.len() {
        let class = combining_class(points[i]);
        if class == 0 {
            continue;
        }
        let mut j = i;
        while j > 0 {
            let previous = combining_class(points[j - 1]);
            if previous == 0 || previous <= class {
                break;
            }
            points.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// The primary composite of a pair, if any.
fn compose_pair(a: u32, b: u32) -> Option<u32> {
    // Hangul L + V -> LV syllable.
    if (HANGUL_L_BASE..HANGUL_L_BASE + HANGUL_L_COUNT).contains(&a)
        && (HANGUL_V_BASE..HANGUL_V_BASE + HANGUL_V_COUNT).contains(&b)
    {
        let lv = (a - HANGUL_L_BASE) * HANGUL_V_COUNT + (b - HANGUL_V_BASE);
        return Some(HANGUL_S_BASE + lv * HANGUL_T_COUNT);
    }
    // Hangul LV + T -> LVT syllable.
    if is_hangul_syllable(a)
        && (a - HANGUL_S_BASE).is_multiple_of(HANGUL_T_COUNT)
        && (HANGUL_T_BASE + 1..HANGUL_T_BASE + HANGUL_T_COUNT).contains(&b)
    {
        return Some(a + (b - HANGUL_T_BASE));
    }
    COMPOSITION_PAIRS
        .binary_search_by_key(&(a, b), |entry| (entry.0, entry.1))
        .ok()
        .map(|i| COMPOSITION_PAIRS[i].2)
}

/// The canonical composition pass over a decomposed, ordered sequence.
fn compose(points: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::with_capacity(points.len());
    let mut starter: Option<usize> = None;
    let mut last_class = 0;
    for &point in points {
        let class = combining_class(point);
        // A point is blocked from the starter when the preceding character is
        // a non-starter with a combining class at or above its own.
        if let Some(at) = starter {
            if last_class < class || last_class == 0 {
                if let Some(composite) = compose_pair(out[at], point) {
                    out[at] = composite;
                    continue;
                }
            }
        }
        out.push(point);
        if class == 0 {
            starter = Some(out.len() - 1);
        }
        last_class = class;
    }
    out
}

/// The NFC normalization of `text`, matching
/// `unicodedata.normalize("NFC", text)`.
pub(super) fn nfc_normalize(text: &str) -> String {
    let mut decomposed = Vec::with_capacity(text.len() + 2);
    for c in text.chars() {
        decompose(&mut decomposed, u32::from(c));
    }
    canonical_order(&mut decomposed);
    compose(&decomposed)
        .into_iter()
        .filter_map(char::from_u32)
        .collect()
}
