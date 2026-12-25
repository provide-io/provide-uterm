// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which answers differ from the majority's: Python's
//! `difflib.SequenceMatcher(None, a, b).ratio()`, with its autojunk heuristic.

use std::collections::HashMap;

/// Characters of an answer that are compared: the newest.
pub const MAX_COMPARED_CHARS: usize = 8192;

/// Steps one [`compute_divergence`] call may spend. The algorithm is cubic at
/// worst and the answers come from the sessions. Past the budget, two answers
/// count as less alike than they are.
const MAX_STEPS: u64 = 1 << 31;

/// Autojunk applies to texts of at least this many characters.
const AUTOJUNK_MIN: usize = 200;

/// The second text of a comparison, indexed once for all comparisons with it.
struct Indexed<'a> {
    text: &'a [char],
    positions: HashMap<char, Vec<usize>>,
}

impl<'a> Indexed<'a> {
    fn new(text: &'a [char]) -> Self {
        let mut positions: HashMap<char, Vec<usize>> = HashMap::new();
        for (at, &c) in text.iter().enumerate() {
            positions.entry(c).or_default().push(at);
        }
        if text.len() >= AUTOJUNK_MIN {
            let popular = text.len() / 100 + 1;
            positions.retain(|_, at| at.len() <= popular);
        }
        Self { text, positions }
    }

    /// `find_longest_match` of `a[alo..ahi]` in `b[blo..bhi]`.
    fn longest_match(
        &self,
        a: &[char],
        (alo, ahi, blo, bhi): (usize, usize, usize, usize),
        steps: &mut u64,
    ) -> (usize, usize, usize) {
        let b = self.text;
        let (mut besti, mut bestj, mut size) = (alo, blo, 0);
        // Match lengths ending at the previous character of `a`, by position
        // in `b`.
        let mut lengths: HashMap<usize, usize> = HashMap::new();
        for (i, c) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut next = HashMap::new();
            let all = self.positions.get(c).map_or(&[][..], Vec::as_slice);
            let from = all.partition_point(|&j| j < blo);
            for &j in all.iter().skip(from).take_while(|&&j| j < bhi) {
                let Some(left) = steps.checked_sub(1) else {
                    return (besti, bestj, size);
                };
                *steps = left;
                let k = j
                    .checked_sub(1)
                    .and_then(|p| lengths.get(&p))
                    .map_or(1, |k| k + 1);
                next.insert(j, k);
                if k > size {
                    (besti, bestj, size) = (i + 1 - k, j + 1 - k, k);
                }
            }
            lengths = next;
        }
        // Popular characters are not indexed, but extend a match.
        while besti > alo && bestj > blo && a.get(besti - 1) == b.get(bestj - 1) {
            (besti, bestj, size) = (besti - 1, bestj - 1, size + 1);
        }
        while besti + size < ahi && bestj + size < bhi && a.get(besti + size) == b.get(bestj + size)
        {
            size += 1;
        }
        (besti, bestj, size)
    }

    fn ratio(&self, a: &[char], steps: &mut u64) -> f64 {
        let total = a.len() + self.text.len();
        if a == self.text {
            return 1.0;
        }
        let mut matches = 0;
        let mut todo = vec![(0, a.len(), 0, self.text.len())];
        while let Some(range) = todo.pop() {
            let (alo, ahi, blo, bhi) = range;
            let (i, j, size) = self.longest_match(a, range, steps);
            if size == 0 {
                continue;
            }
            matches += size;
            if alo < i && blo < j {
                todo.push((alo, i, blo, j));
            }
            if i + size < ahi && j + size < bhi {
                todo.push((i + size, ahi, j + size, bhi));
            }
        }
        #[allow(clippy::cast_precision_loss)] // at most twice MAX_COMPARED_CHARS
        let ratio = 2.0 * matches as f64 / total as f64;
        ratio
    }
}

fn newest_chars(text: &str) -> Vec<char> {
    let mut chars: Vec<char> = text.chars().rev().take(MAX_COMPARED_CHARS).collect();
    chars.reverse();
    chars
}

/// `sum()` over floats, which compensates for rounding: ties must fall alike.
fn py_sum(values: impl Iterator<Item = f64>) -> f64 {
    let (mut sum, mut lost) = (0.0_f64, 0.0);
    for value in values {
        let next = sum + value;
        lost += if sum.abs() >= value.abs() {
            (sum - next) + value
        } else {
            (value - next) + sum
        };
        sum = next;
    }
    sum + lost
}

/// How alike two texts are, from 0 to 1, over their newest
/// [`MAX_COMPARED_CHARS`] characters. Not symmetric.
#[must_use]
pub fn similarity_ratio(a: &str, b: &str) -> f64 {
    let mut steps = MAX_STEPS;
    Indexed::new(&newest_chars(b)).ratio(&newest_chars(a), &mut steps)
}

/// Whether each answer differs from the majority's.
///
/// The majority is the answer most like all others on average. It is itself
/// flagged only when no other answer is within `threshold` of it: then there
/// is no consensus at all.
#[must_use]
pub fn compute_divergence(outputs: &[String], threshold: f64) -> Vec<bool> {
    if outputs.len() < 2 {
        return vec![false; outputs.len()];
    }
    let texts: Vec<Vec<char>> = outputs.iter().map(|o| newest_chars(o)).collect();
    let indexed: Vec<Indexed<'_>> = texts.iter().map(|text| Indexed::new(text)).collect();
    let mut steps = MAX_STEPS;
    // similarity[i][j] is ratio(outputs[i], outputs[j]).
    let similarity: Vec<Vec<f64>> = texts
        .iter()
        .map(|a| indexed.iter().map(|b| b.ratio(a, &mut steps)).collect())
        .collect();
    let mut majority = 0;
    let mut best = f64::NEG_INFINITY;
    for (i, row) in similarity.iter().enumerate() {
        let others = row.iter().enumerate().filter(|&(j, _)| j != i);
        #[allow(clippy::cast_precision_loss)] // a group has few members
        let average = py_sum(others.map(|(_, &ratio)| ratio)) / (row.len() - 1) as f64;
        if average > best {
            (majority, best) = (i, average);
        }
    }
    let to_majority: Vec<f64> = similarity
        .iter()
        .map(|row| row.get(majority).copied().unwrap_or(0.0))
        .collect();
    let alike = |(i, &ratio): (usize, &f64)| i != majority && ratio >= threshold;
    let has_supporters = to_majority.iter().enumerate().any(alike);
    let flag = |(i, &ratio): (usize, &f64)| {
        if i == majority {
            !has_supporters
        } else {
            ratio < threshold
        }
    };
    to_majority.iter().enumerate().map(flag).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exhausted_budget_makes_texts_less_alike_and_ends() {
        let a: Vec<char> = "abcabcabc".chars().collect();
        let b: Vec<char> = "abcabcabd".chars().collect();
        let index = Indexed::new(&b);
        let mut plenty = MAX_STEPS;
        let full = index.ratio(&a, &mut plenty);
        let mut few = 2;
        assert!(index.ratio(&a, &mut few) <= full);
        assert_eq!(few, 0);
    }
}
