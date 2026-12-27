// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! W3C trace context on outbound requests (Python `server/tracing.py`), by way
//! of `provide-telemetry`.

use axum::http::{HeaderMap, HeaderValue};
use provide_telemetry::context::get_context;
use provide_telemetry::propagation::PropagationGuard;
use provide_telemetry::{
    bind_propagation_context, extract_w3c_context, get_trace_context, should_allow,
    PropagationContext,
};

const TRACEPARENT: &str = "traceparent";

/// The trace a task works for, including the caller's sampling decision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Trace(Option<String>);

impl Trace {
    pub(crate) fn extract(value: Option<&str>) -> PropagationContext {
        let parent = value.filter(|raw| {
            raw.len() == 55
                && raw.starts_with("00-")
                && !raw.bytes().any(|b| b.is_ascii_uppercase())
                && should_allow("context", None)
        });
        extract_w3c_context(parent, None, None)
    }

    pub(crate) fn current() -> Self {
        let mut ids = get_trace_context();
        let Some(trace) = ids.remove("trace_id").flatten() else {
            return Self::default();
        };
        let Some(span) = ids.remove("span_id").flatten() else {
            return Self::default();
        };
        let fields = get_context();
        let remote = Self::extract(fields.get(TRACEPARENT).and_then(serde_json::Value::as_str));
        // A new local trace has no parent flags. Never copy them from a different trace.
        let flags = remote
            .traceparent
            .as_deref()
            .filter(|_| remote.trace_id.as_ref() == Some(&trace))
            .and_then(|raw| raw.rsplit_once('-'))
            .map_or("01", |(_, flags)| flags);
        Self(Self::extract(Some(&format!("00-{trace}-{span}-{flags}"))).traceparent)
    }

    /// Bind only the validated parent, without baggage or vendor state.
    pub(crate) fn enter(self) -> PropagationGuard {
        bind_propagation_context(Self::extract(self.0.as_deref()))
    }

    pub(crate) fn add_to(&self, headers: &mut HeaderMap) {
        if let Some(value) = self
            .0
            .as_ref()
            .and_then(|parent| HeaderValue::from_str(parent).ok())
        {
            headers.insert(TRACEPARENT, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(trace_id: Option<&str>, span_id: Option<&str>) -> Option<String> {
        let _local = provide_telemetry::set_trace_context(
            trace_id.map(str::to_owned),
            span_id.map(str::to_owned),
        );
        let _entered = Trace::current().enter();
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
