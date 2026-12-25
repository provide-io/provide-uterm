// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sending a command and collecting the answers.

use futures_util::future::join_all;
use regex::Regex;
use serde_json::{json, Value};

use super::collector::{Capture, Collected};
use super::controller::{FanOutController, Snapshot};
use super::divergence::compute_divergence;
use super::models::{FanOutGroup, FanOutResult, SessionFanOutResult};
use crate::hub::Event;
use crate::serverauth::Principal;

/// One dispatch, as every member is told about it, and whose it is.
struct Dispatch<'a> {
    sender: &'a Principal,
    input: Event,
    notice: Event,
}

fn object(value: Value) -> Event {
    match value {
        Value::Object(map) => map,
        _ => Event::new(),
    }
}

fn answered(worker_id: &str, collected: Collected) -> SessionFanOutResult {
    SessionFanOutResult {
        worker_id: worker_id.to_owned(),
        // A truncated answer must not pass for a complete one.
        ok: !collected.cut_short,
        output_delta: Some(collected.output),
        elapsed_ms: collected.elapsed_ms,
        divergent: false,
    }
}

impl FanOutController {
    /// Sends `command` to the members of a group the caller may read right
    /// now, and reports the others as failed. The timings default to the
    /// group's. Dropping the future stops the dispatch.
    pub async fn send(
        &self,
        group_id: &str,
        command: &str,
        principal: &Principal,
        quiesce_ms: Option<i64>,
        max_response_ms: Option<i64>,
    ) -> FanOutResult {
        let snapshot = match self.authorize(group_id, principal).await {
            Ok(snapshot) => snapshot,
            Err(error) => return self.unsent(group_id, command, Some(error)),
        };
        let timings = (quiesce_ms, max_response_ms);
        if let Some(stopped) = self
            .consult_gate(&snapshot.group, command, principal, timings)
            .await
        {
            return stopped;
        }
        self.dispatch(snapshot, command, principal, timings).await
    }

    pub(super) async fn dispatch(
        &self,
        Snapshot { mut group, refused }: Snapshot,
        command: &str,
        principal: &Principal,
        (quiesce_ms, max_response_ms): (Option<i64>, Option<i64>),
    ) -> FanOutResult {
        group.quiesce_ms = quiesce_ms.unwrap_or(group.quiesce_ms);
        group.max_response_ms = max_response_ms.unwrap_or(group.max_response_ms);
        let mut result = self.unsent(&group.group_id, command, None);
        let dispatch = Dispatch {
            sender: principal,
            input: object(json!({"type": "input", "data": command, "ts": result.sent_at})),
            notice: object(json!({
                "type": "fanout_input",
                "group_id": group.group_id,
                "send_id": result.send_id,
                "command": command,
                "from_principal": principal.subject_id,
            })),
        };
        result.results = if group.is_sequential() {
            self.one_by_one(&group, &dispatch).await
        } else {
            self.all_at_once(&group, &dispatch).await
        };
        flag_divergent(&mut result.results, group.divergence_threshold).await;
        let refused = refused.iter().map(|id| SessionFanOutResult::failed(id));
        result.results.extend(refused);
        for member in &result.results {
            if !member.ok {
                result.failed_sessions.push(member.worker_id.clone());
            }
            if member.divergent {
                result.divergent_sessions.push(member.worker_id.clone());
            }
        }
        result
    }

    fn open(&self, worker_id: &str) -> Option<Capture> {
        Capture::open(self.hub.event_bus(), worker_id)
            .inspect_err(|error| {
                Self::log().warn(&format!("fanout_capture_failed error={error}"));
            })
            .ok()
    }

    /// Tells a member's browsers that the input is not a local hijack.
    async fn notify(&self, worker_id: &str, dispatch: &Dispatch<'_>) {
        if let Err(error) = self.hub.broadcast(worker_id, &dispatch.notice).await {
            Self::log().warn(&format!("fanout_notice_failed error={error}"));
        }
    }

    /// Sends the input and waits for the answer, on the member's own time.
    async fn ask(
        &self,
        worker_id: &str,
        capture: Capture,
        group: &FanOutGroup,
        dispatch: &Dispatch<'_>,
    ) -> SessionFanOutResult {
        if !self.hub.send_worker(worker_id, &dispatch.input).await {
            return SessionFanOutResult::failed(worker_id);
        }
        let collected = capture.collect(group.quiesce_ms, group.max_response_ms);
        let mut collected = collected.await;
        // What the members are compared by and an error pattern is matched
        // with is what the sender reads. Judged by the output itself, they
        // would tell the sender what its copy hides.
        let shown = self
            .hub
            .output_for(worker_id, collected.output, dispatch.sender);
        match shown.await {
            Ok(output) => collected.output = output,
            Err(error) => {
                Self::log().error(&format!("fanout_output_withheld error={error}"));
                return SessionFanOutResult::failed(worker_id);
            }
        }
        answered(worker_id, collected)
    }

    async fn all_at_once(
        &self,
        group: &FanOutGroup,
        dispatch: &Dispatch<'_>,
    ) -> Vec<SessionFanOutResult> {
        // Every member is listened to before any is given input, so none can
        // answer unheard. One that cannot be listened to is not sent to.
        let members: Vec<_> = group
            .worker_ids
            .iter()
            .map(|id| (id, self.open(id)))
            .collect();
        let ready = members.iter().filter(|(_, capture)| capture.is_some());
        join_all(ready.map(|(id, _)| self.notify(id, dispatch))).await;
        join_all(members.into_iter().map(|(id, capture)| async move {
            match capture {
                Some(capture) => self.ask(id, capture, group, dispatch).await,
                None => SessionFanOutResult::failed(id),
            }
        }))
        .await
    }

    async fn one_by_one(
        &self,
        group: &FanOutGroup,
        dispatch: &Dispatch<'_>,
    ) -> Vec<SessionFanOutResult> {
        // Checked when the group was made. It is matched as `re.search` does,
        // without the flags it was checked with.
        let error_pattern = group
            .error_pattern
            .as_deref()
            .filter(|_| group.stop_on_first_error)
            .and_then(|pattern| Regex::new(pattern).ok());
        let mut results = Vec::with_capacity(group.worker_ids.len());
        let mut stopped = false;
        for id in &group.worker_ids {
            let capture = if stopped { None } else { self.open(id) };
            let Some(capture) = capture else {
                results.push(SessionFanOutResult::failed(id));
                continue;
            };
            self.notify(id, dispatch).await;
            let result = self.ask(id, capture, group, dispatch).await;
            stopped = match (&error_pattern, &result.output_delta) {
                (Some(pattern), Some(output)) => pattern.is_match(output),
                _ => false,
            };
            results.push(result);
        }
        results
    }
}

/// Compares the complete answers. Off the async threads: it is pure
/// computation, of up to seconds.
async fn flag_divergent(results: &mut [SessionFanOutResult], threshold: f64) {
    let complete: Vec<String> = results
        .iter()
        .filter(|result| result.ok)
        .filter_map(|result| result.output_delta.clone())
        .collect();
    if complete.len() < 2 {
        return;
    }
    let compared = tokio::task::spawn_blocking(move || compute_divergence(&complete, threshold));
    let flags = compared.await.unwrap_or_else(|error| {
        FanOutController::log().error(&format!("fanout_divergence_failed error={error}"));
        Vec::new()
    });
    for (result, divergent) in results.iter_mut().filter(|r| r.ok).zip(flags) {
        result.divergent = divergent;
    }
}
