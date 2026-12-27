// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Controls for fuzz targets that create real loopback connections.

use std::sync::LazyLock;
use std::time::Duration;

fn delay(value: Option<&str>) -> Option<Duration> {
    let Some(raw) = value else {
        return Some(Duration::ZERO);
    };
    let millis = raw.parse::<u64>().ok()?;
    (1..=1000)
        .contains(&millis)
        .then(|| Duration::from_millis(millis))
}

/// Limit socket churn on shared hosts without changing any exchange timeout.
/// By default, run as fast as the target allows.
pub fn pace_connection() {
    static DELAY: LazyLock<Duration> = LazyLock::new(|| {
        let value = std::env::var_os("UTERM_FUZZ_SOCKET_DELAY_MS");
        let raw = value.as_ref().map(|v| v.to_str().expect("expected UTF-8"));
        delay(raw).expect("UTERM_FUZZ_SOCKET_DELAY_MS must be an integer from 1 to 1000")
    });
    if !DELAY.is_zero() {
        std::thread::sleep(*DELAY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_pacing_is_optional_and_bounded() {
        assert_eq!(delay(None), Some(Duration::ZERO));
        assert_eq!(delay(Some("1")), Some(Duration::from_millis(1)));
        assert_eq!(delay(Some("1000")), Some(Duration::from_secs(1)));
        for value in ["", "0", "-1", "1001", "1.5", " 20", "18446744073709551616"] {
            assert_eq!(delay(Some(value)), None);
        }
    }
}
