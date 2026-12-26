// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Python's `statistics.variance`.

use num_bigint::{BigInt, BigUint};

/// How many bits of a quotient are worked out: more than a float has.
const QUOTIENT_BITS: i64 = 64;
/// The exponent of the smallest float there is.
const MIN_EXPONENT: i64 = -1074;

/// The variance of a sample, 0 for fewer than two values.
///
/// As in Python it is worked out exactly and rounded once, at the end. In
/// floats the last place would often be another one.
pub(crate) fn variance(data: &[f64]) -> f64 {
    let count = i64::try_from(data.len()).unwrap_or(i64::MAX);
    if count < 2 {
        return 0.0;
    }
    if !data.iter().all(|value| value.is_finite()) {
        return f64::NAN;
    }
    let parts: Vec<_> = data.iter().map(|value| integer_ratio(*value)).collect();
    let exponent = parts.iter().map(|part| part.1).min().unwrap_or_default();
    let (mut sum, mut squares) = (BigInt::ZERO, BigInt::ZERO);
    for (integer, own) in parts {
        let value = BigInt::from(integer) << (own - exponent);
        squares += &value * &value;
        sum += value;
    }
    let above = squares * count - &sum * &sum;
    let below = BigInt::from(count) * (count - 1);
    quotient(above.magnitude(), below.magnitude(), 2 * exponent)
}

/// `value` as a whole number times a power of two.
fn integer_ratio(value: f64) -> (i64, i64) {
    let bits = value.to_bits();
    let raw = i64::try_from(bits >> 52 & 0x7ff).unwrap_or_default();
    let fraction = i64::try_from(bits & ((1 << 52) - 1)).unwrap_or_default();
    let magnitude = if raw == 0 {
        fraction
    } else {
        fraction | 1 << 52
    };
    let sign = if value.is_sign_negative() { -1 } else { 1 };
    (sign * magnitude, raw.max(1) + MIN_EXPONENT - 1)
}

/// The float nearest to `above / below * 2^exponent`.
fn quotient(above: &BigUint, below: &BigUint, exponent: i64) -> f64 {
    let bits = |number: &BigUint| i64::try_from(number.bits()).unwrap_or(i64::MAX);
    if above.bits() == 0 {
        return 0.0;
    }
    // Two bits below what the smallest float has are enough to round by.
    let shift = (QUOTIENT_BITS + bits(below) - bits(above)).min(exponent - MIN_EXPONENT + 2);
    let (above, below) = if shift < 0 {
        (above.clone(), below << -shift)
    } else {
        (above << shift, below.clone())
    };
    let whole = &above / &below;
    let is_exact = &whole * &below == above;
    let whole = u128::try_from(whole).unwrap_or(u128::MAX) | u128::from(!is_exact);
    scaled(whole, exponent - shift)
}

/// `whole * 2^exponent`, rounded to even once: every step but the last is exact.
#[allow(clippy::cast_precision_loss)] // It is what rounds.
fn scaled(whole: u128, mut exponent: i64) -> f64 {
    const LARGEST_STEP: i32 = 1000;
    let mut value = whole as f64;
    while exponent != 0 {
        let step = if exponent < 0 {
            -LARGEST_STEP
        } else {
            LARGEST_STEP
        };
        let step =
            i32::try_from(exponent).map_or(step, |all| all.clamp(-LARGEST_STEP, LARGEST_STEP));
        value *= 2f64.powi(step);
        exponent -= i64::from(step);
    }
    value
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const CORPUS: &str = include_str!("../../../provide-uterm-ts/testdata/pystats_golden.json");

    fn rows(corpus: &Value, section: &str) -> Vec<Value> {
        corpus[section].as_array().unwrap().clone()
    }

    #[test]
    fn variances_are_exact_to_the_last_place() {
        let corpus: Value = serde_json::from_str(CORPUS).unwrap();
        let rows = rows(&corpus, "variances");
        assert_eq!(rows.len(), 18);
        for row in rows {
            let data = row["data"].as_array().unwrap().iter();
            let data: Vec<_> = data.map(|value| value.as_f64().unwrap()).collect();
            assert_eq!(
                Some(variance(&data)),
                row["variance"].as_f64(),
                "{}",
                row["name"]
            );
        }
    }

    #[test]
    fn a_float_is_a_whole_number_times_a_power_of_two() {
        let corpus: Value = serde_json::from_str(CORPUS).unwrap();
        let rows = rows(&corpus, "ratios");
        assert_eq!(rows.len(), 12);
        for row in rows {
            let part = |key: &str| row[key].as_str().unwrap().parse::<BigInt>().unwrap();
            let (whole, exponent) = integer_ratio(row["value"].as_f64().unwrap());
            let (mut above, mut below) = (BigInt::from(whole), BigInt::from(1));
            if exponent < 0 {
                below <<= -exponent;
            } else {
                above <<= exponent;
            }
            let (numerator, denominator) = (part("numerator"), part("denominator"));
            assert_eq!(above * denominator, below * numerator, "{}", row["name"]);
        }
    }

    /// By `statistics.variance` of `CPython`.
    #[test]
    fn the_ends_of_the_range() {
        for (data, want) in [
            (&[][..], 0.0f64),
            (&[7.0][..], 0.0),
            (&[1.0, f64::MIN_POSITIVE][..], 0.5),
            (&[0.0, 3e-162][..], 5e-324),
            (&[0.0, 1e-161, 7e-162][..], 2.5e-323),
            (&[0.0, 1e-170][..], 0.0),
            (&[-1e150, 1e150, 0.0][..], 9.999_999_999_999_999e299),
        ] {
            assert_eq!(variance(data).to_bits(), want.to_bits(), "{data:?}");
        }
        assert!(variance(&[0.0, f64::INFINITY]).is_nan());
    }
}
