// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Typing behaviour and its audit (Go `hub/router_behavioral.go`).

use std::collections::VecDeque;

use super::errors::PolicyGateError;
use super::ext::{ConnectionHeuristics, PolicyAction};
use super::socket::BrowserConn;
use super::termhub::TermHub;

/// Input times remembered per browser.
const KEYSTROKE_RING_MAX: usize = 50;

/// Close code for a policy violation.
const POLICY_VIOLATION: u16 = 1008;

fn count(n: usize) -> f64 {
    u32::try_from(n).map_or(f64::from(u32::MAX), f64::from)
}

/// Frames per second, and the sample variance of the gaps between them.
fn cps_and_jitter(times: &VecDeque<f64>) -> (f64, f64) {
    let (Some(first), Some(last)) = (times.front(), times.back()) else {
        return (0.0, 0.0);
    };
    let gaps: Vec<f64> = times
        .iter()
        .zip(times.iter().skip(1))
        .map(|(a, b)| b - a)
        .collect();
    let n = count(gaps.len());
    let duration = last - first;
    let cps = if duration > 0.0 { n / duration } else { 0.0 };
    if gaps.len() < 2 {
        return (cps, 0.0);
    }
    let mean = gaps.iter().sum::<f64>() / n;
    let squares: f64 = gaps.iter().map(|gap| (gap - mean) * (gap - mean)).sum();
    (cps, squares / (n - 1.0))
}

impl TermHub {
    /// Notes that `source` sent an input frame now.
    pub fn record_keystroke(&self, source: &BrowserConn) {
        let now = self.monotonic();
        let mut state = self.registry.lock();
        if let Some(record) = state.browsers.get_mut(source) {
            record.keystrokes.push_back(now);
            if record.keystrokes.len() > KEYSTROKE_RING_MAX {
                record.keystrokes.pop_front();
            }
        }
    }

    /// How `source` has been typing.
    #[must_use]
    pub fn get_heuristics(&self, source: &BrowserConn) -> ConnectionHeuristics {
        let (cps, jitter) = {
            let state = self.registry.lock();
            state
                .browsers
                .get(source)
                .map_or((0.0, 0.0), |record| cps_and_jitter(&record.keystrokes))
        };
        ConnectionHeuristics {
            cps,
            jitter,
            timestamp: self.wall(),
        }
    }

    /// Has the audit gate judge every browser and closes those it denies. A
    /// browser that cannot be judged stays, and the others are still judged.
    pub async fn audit_all_browsers(&self) {
        if self.config().behavioral_audit_gate.is_none() {
            return;
        }
        let browsers: Vec<(String, BrowserConn)> = {
            let state = self.registry.lock();
            state
                .workers
                .iter()
                .flat_map(|(id, st)| st.browsers.keys().map(|ws| (id.clone(), ws.clone())))
                .collect()
        };
        for (worker_id, ws) in browsers {
            if let Err(error) = self.audit_browser(&worker_id, &ws).await {
                Self::log().warn(&format!(
                    "behavioral_audit_failed worker_id={worker_id} error={error}"
                ));
            }
        }
    }

    async fn audit_browser(
        &self,
        worker_id: &str,
        ws: &BrowserConn,
    ) -> Result<(), PolicyGateError> {
        let Some(gate) = &self.config().behavioral_audit_gate else {
            return Ok(());
        };
        let context = self
            .prepare_policy_context(ws, worker_id, Some("behavioral_audit"))
            .await?;
        let thresholds = self.config().behavioral_thresholds;
        let decision = gate
            .audit_connection(self.get_heuristics(ws), &context, thresholds)
            .await?;
        if decision.action == PolicyAction::Deny {
            let reason = decision.reason.as_deref().filter(|given| !given.is_empty());
            let reason = reason.unwrap_or("Behavioral anomaly");
            Self::log().warn(&format!(
                "behavioral_audit_denied worker_id={worker_id} reason={reason}"
            ));
            self.close_browser(ws, POLICY_VIOLATION, reason).await;
        }
        Ok(())
    }

    /// Audits every browser at the configured interval until dropped. Run it
    /// with [`spawn_background`](Self::spawn_background).
    pub async fn run_behavioral_audit_loop(&self) {
        loop {
            self.clock()
                .sleep(self.config().behavioral_audit_interval_s)
                .await;
            self.audit_all_browsers().await;
        }
    }
}
