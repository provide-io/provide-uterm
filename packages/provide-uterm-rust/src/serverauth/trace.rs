// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! W3C trace context on outbound requests (Python `server/tracing.py`), by way
//! of `provide-telemetry`.

use axum::http::{HeaderMap, HeaderValue};
use provide_telemetry::context::ContextGuard;
use provide_telemetry::{get_trace_context, set_trace_context};

const TRACEPARENT: &str = "traceparent";

/// The trace a task works for, to be taken along to another task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Trace {
    trace_id: Option<String>,
    span_id: Option<String>,
}

impl Trace {
    /// The current task's.
    pub(crate) fn current() -> Self {
        let mut context = get_trace_context();
        let mut take = |name| context.remove(name).flatten();
        Self {
            trace_id: take("trace_id"),
            span_id: take("span_id"),
        }
    }

    /// Makes it the current task's until the guard is dropped.
    pub(crate) fn enter(self) -> ContextGuard {
        set_trace_context(self.trace_id, self.span_id)
    }

    /// Adds the `traceparent` header, if there is a trace: an id of zeros says
    /// that there is none.
    pub(crate) fn add_to(&self, headers: &mut HeaderMap) {
        let is_real = |id: &&String| id.bytes().any(|byte| byte != b'0');
        let trace_id = self.trace_id.as_ref().filter(is_real);
        let span_id = self.span_id.as_ref().filter(is_real);
        if let (Some(trace_id), Some(span_id)) = (trace_id, span_id) {
            if let Ok(value) = HeaderValue::from_str(&format!("00-{trace_id}-{span_id}-01")) {
                headers.insert(TRACEPARENT, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(trace_id: Option<&str>, span_id: Option<&str>) -> Option<String> {
        let trace = Trace {
            trace_id: trace_id.map(str::to_owned),
            span_id: span_id.map(str::to_owned),
        };
        let _entered = trace.enter();
        let mut headers = HeaderMap::new();
        Trace::current().add_to(&mut headers);
        let value = headers.get(TRACEPARENT)?;
        Some(value.to_str().unwrap().to_owned())
    }

    #[test]
    fn only_a_trace_there_is_has_a_header() {
        let (trace, span) = ("4b".repeat(16), "c7".repeat(8));
        let (trace, span) = (trace.as_str(), span.as_str());
        assert_eq!(
            header(Some(trace), Some(span)).unwrap(),
            format!("00-{trace}-{span}-01")
        );
        let (no_trace, no_span) = ("0".repeat(32), "0".repeat(16));
        for (trace, span) in [
            (None, None),
            (Some(trace), None),
            (None, Some(span)),
            (Some(no_trace.as_str()), Some(span)),
            (Some(trace), Some(no_span.as_str())),
            (Some(""), Some(span)),
            (Some("a\nb"), Some(span)),
        ] {
            assert_eq!(header(trace, span), None, "{trace:?} {span:?}");
        }
    }
}
