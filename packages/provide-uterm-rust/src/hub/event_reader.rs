// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What one reader may see of a session's events (Python `hub/event_view.py`).
//!
//! The ring and the bus hold one copy for everybody, redacted by the server's
//! own rules only. The policy of the reader's role, which the live screen is
//! redacted by, is applied here.

use std::sync::Arc;

use super::errors::PolicyGateError;
use super::eventbus::{
    Delivery, Event, EventBus, EventBusError, ScreenPattern, Subscription, Until,
};
use super::ext::{OutputPolicyGate, PolicyContext};
use super::router_redaction::{is_content_event, redact_event, without_people};
use super::socket::BrowserConn;
use super::termhub::TermHub;

/// Why events cannot be read as they happen.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WatchError {
    /// The bus refused the subscription.
    #[error(transparent)]
    Bus(#[from] EventBusError),
    /// Nobody could say what must be hidden from the reader.
    #[error(transparent)]
    Policy(#[from] PolicyGateError),
}

/// An event that may hold what its reader must not see. Only
/// [`EventReader::show`] gives it out.
#[derive(Debug)]
pub struct Unread(Event);

/// The events of one worker as one reader may see them.
#[derive(Debug)]
pub struct EventReader {
    events: Subscription,
    view: Option<View>,
}

/// The reader's role was resolved when it subscribed. Its rules are asked for
/// with every event, as they are for every frame that is broadcast.
struct View {
    hub: TermHub,
    policy: Option<(Arc<dyn OutputPolicyGate>, PolicyContext)>,
    /// Whether the reader is not told of the people in the session.
    only_watches: bool,
    pattern: Option<ScreenPattern>,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View").finish_non_exhaustive()
    }
}

impl EventReader {
    /// Waits for the next event; `None` once there will be no more. Like
    /// [`Subscription::recv`] it can be cancelled without losing one.
    pub async fn recv(&self) -> Option<Unread> {
        match self.events.recv().await {
            Delivery::Event(event) => Some(Unread(event)),
            Delivery::Closed => None,
        }
    }

    /// The event as the reader may see it; `None` if it is not for them, or their
    /// pattern does not match what they may see.
    ///
    /// # Errors
    /// When the gate fails: the reader must not be shown the event then.
    pub async fn show(&self, event: Unread) -> Result<Option<Event>, PolicyGateError> {
        let Unread(mut event) = event;
        let Some(view) = &self.view else {
            return Ok(Some(event));
        };
        if view.only_watches {
            let Some(seen) = without_people(event) else {
                return Ok(None);
            };
            event = seen;
        }
        if let Some((gate, context)) = view.policy.as_ref().filter(|_| is_content_event(&event)) {
            let rules = gate.get_redaction_rules(context).await?;
            if !rules.is_empty() {
                event = redact_event(&event, &*view.hub.redactor(&rules)?);
            }
        }
        let is_wanted = view
            .pattern
            .as_ref()
            .is_none_or(|pattern| pattern.matches(&event));
        Ok(is_wanted.then_some(event))
    }

    /// Events lost because the reader was too slow.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.events.dropped()
    }
}

impl TermHub {
    /// Subscribes `reader` to the events of `worker_id`. `event_types` of `None`
    /// accepts every type; `pattern` filters on the screen the reader is shown,
    /// as matching the stored one would tell what is hidden. Without a reader
    /// nothing is hidden. `until` says how long.
    ///
    /// # Errors
    /// The bus refuses the subscription, or the gate or identity provider fails.
    pub async fn read_events(
        &self,
        bus: &EventBus,
        worker_id: &str,
        event_types: Option<&[&str]>,
        pattern: Option<&str>,
        reader: Option<&BrowserConn>,
        until: Until,
    ) -> Result<EventReader, WatchError> {
        let gate = self.config().output_policy_gate.as_ref();
        let only_watches = reader.is_some_and(|reader| reader.socket().only_watches());
        let Some(reader) = reader.filter(|_| gate.is_some() || only_watches) else {
            let events = bus.watch_until(worker_id, event_types, pattern, until)?;
            return Ok(EventReader { events, view: None });
        };
        let pattern = pattern
            .map(|pattern| bus.compile(pattern))
            .transpose()
            .map_err(EventBusError::from)?;
        let policy = match gate {
            Some(gate) => {
                let context = self.prepare_policy_context(reader, worker_id, Some("output"));
                Some((Arc::clone(gate), context.await?))
            }
            None => None,
        };
        let events = bus.watch_until(worker_id, event_types, None, until)?;
        let view = View {
            hub: self.clone(),
            policy,
            only_watches,
            pattern,
        };
        Ok(EventReader {
            events,
            view: Some(view),
        })
    }

    /// Events of the ring as `reader` may see them: by the output policy, and by
    /// whether they only watch. The rules are asked for once for all of them.
    ///
    /// # Errors
    /// When the gate or identity provider fails: do not send the events then.
    pub async fn redact_events_for_recipient(
        &self,
        worker_id: &str,
        mut events: Vec<Event>,
        reader: &BrowserConn,
    ) -> Result<Vec<Event>, PolicyGateError> {
        if reader.socket().only_watches() {
            events = events.into_iter().filter_map(without_people).collect();
        }
        let Some(redactor) = self.redactor_for(worker_id, reader).await? else {
            return Ok(events);
        };
        let shown = events.iter().map(|event| redact_event(event, &redactor));
        Ok(shown.collect())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::redaction::{RedactionRule, StreamRedactor};

    fn event(value: &Value) -> Event {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn an_event_keeps_its_form() {
        let redactor = StreamRedactor::new(&[RedactionRule::new("SECRET", "x")]).unwrap();
        for (before, after) in [
            // Fields the frame would have and the event has not are not added.
            (
                json!({"type": "snapshot", "data": {}}),
                json!({"type": "snapshot", "data": {}}),
            ),
            (
                json!({"seq": 1, "type": "analysis", "data": {"raw": ["SECRET"]}}),
                json!({"seq": 1, "type": "analysis", "data": {"raw": ["x"]}}),
            ),
            (
                json!({"type": "term", "data": "SECRET"}),
                json!({"type": "term", "data": "SECRET"}),
            ),
            (
                json!({"type": "note", "data": {"data": "SECRET"}}),
                json!({"type": "note", "data": {"data": "SECRET"}}),
            ),
        ] {
            assert_eq!(redact_event(&event(&before), &redactor), event(&after));
        }
    }
}
