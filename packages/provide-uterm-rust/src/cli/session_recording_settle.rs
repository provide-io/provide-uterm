// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! When a session's own screen is due in its recording.
//!
//! Only a screen sent to a viewer is recorded by itself, so the recording of
//! a session nobody watched would hold no screens. With
//! `recording.screen_interval_s` set, the current screen is recorded once
//! output settles: a repaint arrives as many chunks, and a screen for each
//! would be a recording of halves.

use crate::defaults::RECORDED_SCREEN_SETTLE_S;

/// The output seen and the screens recorded, in the recorder's monotonic
/// seconds. Outlives a connection, as the session does.
#[derive(Debug, Default)]
pub(super) struct ScreenTiming {
    /// How often, at most, a screen is recorded; 0 is never.
    interval: f64,
    /// When the first output no recorded screen holds came.
    unrecorded_since: Option<f64>,
    last_output_at: f64,
    /// Counts output, for a clock too coarse to tell two apart.
    outputs: u64,
    last_screen: Option<(f64, String)>,
}

impl ScreenTiming {
    pub(super) fn new(interval: f64) -> Self {
        Self {
            // NaN is off as well.
            interval: if interval > 0.0 { interval } else { 0.0 },
            ..Self::default()
        }
    }

    pub(super) fn records_screens(&self) -> bool {
        self.interval > 0.0
    }

    /// Output was sent.
    pub(super) fn output(&mut self, now: f64) {
        self.last_output_at = now;
        self.outputs = self.outputs.wrapping_add(1);
        self.unrecorded_since.get_or_insert(now);
    }

    /// How much output there was, to give to [`Self::keep_since`].
    pub(super) fn outputs(&self) -> u64 {
        self.outputs
    }

    /// `screen` was recorded, whoever asked for it.
    pub(super) fn recorded(&mut self, now: f64, screen: &str) {
        self.unrecorded_since = None;
        self.last_screen = Some((now, screen.to_owned()));
    }

    /// Whether output waits for a screen.
    pub(super) fn owed(&self) -> bool {
        self.unrecorded_since.is_some()
    }

    /// Whether `screen` is the last recorded; if so nothing waits for it.
    pub(super) fn unchanged(&mut self, screen: &str) -> bool {
        let same = matches!(&self.last_screen, Some((_, last)) if last == screen);
        if same {
            self.unrecorded_since = None;
        }
        same
    }

    /// Output that came after `outputs` was read may not be on the screen
    /// recorded since: it stays owed one.
    pub(super) fn keep_since(&mut self, outputs: u64) {
        if self.outputs != outputs {
            self.unrecorded_since = Some(self.last_output_at);
        }
    }

    /// Whether a screen is due: output waits, the last screen is an interval
    /// old, and output has paused or has gone on for an interval.
    pub(super) fn due(&self, now: f64) -> bool {
        let Some(since) = self.unrecorded_since else {
            return false;
        };
        let last = self.last_screen.as_ref();
        let rested = last.is_none_or(|(at, _)| now - at >= self.interval);
        let quiet = now - self.last_output_at >= RECORDED_SCREEN_SETTLE_S;
        self.records_screens() && rested && (quiet || now - since >= self.interval)
    }
}

#[cfg(test)]
mod tests {
    use super::ScreenTiming;

    #[test]
    fn a_screen_is_due_once_output_settles_and_the_interval_has_passed() {
        let mut timing = ScreenTiming::new(2.0);
        assert!(!timing.due(100.0), "no output");
        timing.output(100.0);
        assert!(!timing.due(100.1), "still going");
        assert!(timing.due(100.25), "the first is not held back");
        timing.recorded(100.25, "a");
        assert!(!timing.due(200.0), "nothing owed");
        timing.output(100.3);
        assert!(!timing.due(101.0), "too soon after the last");
        assert!(timing.due(102.25));
    }

    #[test]
    fn output_that_never_pauses_is_recorded_once_an_interval() {
        let mut timing = ScreenTiming::new(1.0);
        let mut recorded = 0;
        for tick in 0..40_i32 {
            let now = f64::from(tick) * 0.125;
            timing.output(now);
            if timing.due(now) {
                timing.recorded(now, "x");
                recorded += 1;
            }
        }
        assert_eq!(recorded, 4);
    }

    #[test]
    fn an_interval_that_is_not_one_records_nothing() {
        for interval in [0.0, -1.0, f64::NAN, f64::NEG_INFINITY] {
            let mut timing = ScreenTiming::new(interval);
            timing.output(0.0);
            assert!(!timing.records_screens());
            assert!(!timing.due(1e9));
        }
    }

    #[test]
    fn a_huge_interval_records_the_first_screen_only() {
        for interval in [f64::MAX, f64::INFINITY] {
            let mut timing = ScreenTiming::new(interval);
            timing.output(0.0);
            assert!(timing.due(1.0));
            timing.recorded(1.0, "a");
            timing.output(2.0);
            assert!(!timing.due(1e18));
        }
    }

    #[test]
    fn output_during_the_build_stays_owed() {
        let mut timing = ScreenTiming::new(1.0);
        timing.output(1.0);
        let before = timing.outputs();
        timing.output(1.0);
        timing.recorded(2.0, "a");
        timing.keep_since(before);
        assert!(timing.owed());
        let before = timing.outputs();
        assert!(timing.unchanged("a"));
        timing.keep_since(before);
        assert!(!timing.owed());
    }
}
