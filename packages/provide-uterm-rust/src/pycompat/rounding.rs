// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! CPython `round()`: ties go to the even neighbour, and the tie test is
//! asked of the exact stored value.

/// `round(value)`: the nearest integer, ties to even.
///
/// Never returns `-0.0`, because CPython's result is an integer.
pub fn round(value: f64) -> f64 {
    value.round_ties_even() + 0.0
}

/// `round(value, ndigits)` for a non-negative number of decimal places.
///
/// Not `round(value * 10^n) / 10^n`: scaling can move a value onto or off a
/// tie. Decimal formatting works on the exact stored value and breaks ties to
/// even, and parsing the result back is correctly rounded — the same two
/// steps CPython takes. NaN and the infinities pass through.
pub fn round_to(value: f64, ndigits: usize) -> f64 {
    if !value.is_finite() {
        return value;
    }
    format!("{value:.ndigits$}").parse().unwrap_or(value)
}
