// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `Range` header as Starlette's `FileResponse` reads it.

use crate::server::body::python_int;

/// Most ranges answered one by one; more get the whole file.
const MAX_RANGES: usize = 100;

/// Why a range is not served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeError {
    /// 400 with this message.
    Malformed(&'static str),
    /// 416: it starts past the end.
    Unsatisfiable,
}

/// The parts of a file of `size` bytes a header asks for, as half-open
/// intervals, sorted and apart from each other. None means the whole file.
pub(super) fn parse(header: &str, size: u64) -> Result<Vec<(u64, u64)>, RangeError> {
    let (units, wanted) = header
        .split_once('=')
        .ok_or(RangeError::Malformed("Malformed range header."))?;
    if !units.trim().eq_ignore_ascii_case("bytes") {
        return Err(RangeError::Malformed("Only support bytes range"));
    }
    if wanted.split(',').count() > MAX_RANGES {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(size).unwrap_or(i64::MAX);
    let wanted: Vec<(i64, i64)> = wanted
        .split(',')
        .filter_map(|part| interval(part, limit))
        .collect();
    if wanted.is_empty() {
        return Err(RangeError::Malformed(
            "Range header: range must be requested",
        ));
    }
    if wanted.iter().any(|(start, _)| !(0..limit).contains(start)) {
        return Err(RangeError::Unsatisfiable);
    }
    if wanted.iter().any(|(start, end)| start >= end) {
        return Err(RangeError::Malformed(
            "Range header: start must be less than end",
        ));
    }
    Ok(merge(wanted))
}

/// One `start-end`, `start-` or `-length`. Anything else is skipped.
fn interval(part: &str, size: i64) -> Option<(i64, i64)> {
    let (first, last) = part.trim().split_once('-')?;
    let (first, last) = (first.trim(), last.trim());
    match (first.is_empty(), last.is_empty()) {
        (true, true) => None,
        (true, false) => Some((size.saturating_sub(python_int(last)?).max(0), size)),
        (false, true) => Some((python_int(first)?, size)),
        (false, false) => {
            let (first, last) = (python_int(first)?, python_int(last)?);
            Some((first, last.saturating_add(1).min(size)))
        }
    }
}

/// Sorts intervals and joins those that touch.
fn merge(mut wanted: Vec<(i64, i64)>) -> Vec<(u64, u64)> {
    wanted.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in wanted {
        // Both were found to be within the file.
        let (start, end) = (start.unsigned_abs(), end.unsigned_abs());
        match merged.last_mut() {
            Some((_, last)) if start <= *last => *last = end.max(*last),
            _ => merged.push((start, end)),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn unsatisfiable_comes_before_backwards() {
        // Starlette checks every start before any order:
        // FileResponse._parse_range_header("bytes=5-2,100-", 10)
        assert_eq!(parse("bytes=5-2,100-", 10), Err(RangeError::Unsatisfiable));
        assert_eq!(parse("bytes=0-0", 0), Err(RangeError::Unsatisfiable));
        assert_eq!(parse("bytes=-0", 10), Err(RangeError::Unsatisfiable));
    }

    proptest! {
        #[test]
        fn what_is_served_is_inside_and_in_order(header in "(bytes)?=?[0-9, -]{0,40}", size in 0u64..200) {
            if let Ok(ranges) = parse(&header, size) {
                prop_assert!(ranges.iter().all(|(start, end)| start < end && *end <= size));
                prop_assert!(ranges.windows(2).all(|pair| pair[0].1 < pair[1].0));
            }
        }
    }
}
