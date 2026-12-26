// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session's events as Server-Sent Events.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderName, StatusCode};
use axum::response::{IntoResponse as _, Response};
use bytes::Bytes;
use futures_util::stream;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};

use super::streams::{admit, Slot, Watched};
use crate::hub::{BrowserConn, Event, EventBusError, EventReader, Until, WatchError};
use crate::pycompat::{dumps_map_bounded, DumpsLimits, DumpsOptions};
use crate::server::routes_sessions::{policy_unavailable, watch_filter};
use crate::server::{ApiError, AppState, AuthPrincipal, PathId, QueryParams};
use crate::serverauth::Principal;

/// How long a stream is silent before it says that it is still there.
pub(super) const HEARTBEAT: Duration = Duration::from_secs(15);
/// How long a stream lasts without an event. The browser opens a new one.
pub(super) const IDLE_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// How long a client may take to read an item.
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest event sent, in bytes of JSON.
pub(super) const MAX_EVENT_BYTES: usize = 1024 * 1024;
/// Deepest event sent.
const MAX_EVENT_DEPTH: usize = 64;

const HEARTBEAT_ITEM: &str = "data: {\"type\":\"heartbeat\"}\n\n";
const DISCONNECTED_ITEM: &str = "data: {\"type\":\"worker_disconnected\"}\n\n";
const REVOKED_ITEM: &str =
    "data: {\"type\": \"viewer_access_revoked\", \"reason\": \"viewer access revoked\"}\n\n";

/// An event as the stream carries it. JSON escapes line breaks, so it is
/// always one line.
fn item(event: &Event) -> String {
    let limits = DumpsLimits {
        max_depth: MAX_EVENT_DEPTH,
        max_bytes: MAX_EVENT_BYTES,
    };
    let style = &DumpsOptions::PYTHON_DEFAULT;
    let text = dumps_map_bounded(event, style, limits).unwrap_or_else(|| {
        let kind = event.get("type").and_then(Value::as_str);
        let kind: Option<String> = kind.map(|kind| kind.chars().take(64).collect());
        let seq = event.get("seq").filter(|seq| seq.is_number());
        json!({"type": "event_too_large", "event_type": kind, "seq": seq}).to_string()
    });
    format!("data: {text}\n\n")
}

/// An open stream, from the subscription to the response's body.
struct Relay {
    state: AppState,
    principal: Arc<Principal>,
    session_id: String,
    events: EventReader,
    watched: Option<Watched>,
    out: mpsc::Sender<Bytes>,
    _slot: Slot,
}

impl Relay {
    /// Hands on an item; `false` once the client is gone or stopped reading.
    async fn send(&self, item: impl Into<Bytes>) -> bool {
        let sent = timeout(WRITE_TIMEOUT, self.out.send(item.into())).await;
        matches!(sent, Ok(Ok(())))
    }

    fn revoked(&self) -> bool {
        let authz = &self.state.authz;
        authz.share_viewer_revoked(&self.principal, &self.session_id)
    }

    async fn run(mut self) {
        let mut last_event = Instant::now();
        loop {
            let revoked = async {
                match &mut self.watched {
                    Some(watched) => watched.revoked().await,
                    None => std::future::pending().await,
                }
            };
            let delivery = tokio::select! {
                biased;
                () = self.state.stopping() => return,
                () = revoked => {
                    self.send(REVOKED_ITEM).await;
                    return;
                }
                () = self.out.closed() => return,
                delivery = timeout(HEARTBEAT, self.events.recv()) => delivery,
            };
            let item = match delivery {
                Err(_) if last_event.elapsed() >= IDLE_TIMEOUT => return,
                Err(_) => Bytes::from_static(HEARTBEAT_ITEM.as_bytes()),
                Ok(None) => {
                    self.send(DISCONNECTED_ITEM).await;
                    return;
                }
                Ok(Some(event)) => {
                    // Whoever revoked it may not have ended the stream yet.
                    if self.revoked() {
                        self.send(REVOKED_ITEM).await;
                        return;
                    }
                    match self.events.show(event).await {
                        Ok(Some(event)) => {
                            last_event = Instant::now();
                            item(&event).into()
                        }
                        Ok(None) => continue,
                        Err(error) => {
                            policy_unavailable(&error);
                            return;
                        }
                    }
                }
            };
            let stopping = self.state.clone();
            let sent = tokio::select! {
                sent = self.send(item) => sent,
                () = stopping.stopping() => false,
            };
            if !sent {
                return;
            }
        }
    }
}

fn respond(body: Body) -> Response {
    let headers = [
        (CONTENT_TYPE, "text/event-stream; charset=utf-8"),
        (CACHE_CONTROL, "no-cache"),
        (HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    (headers, body).into_response()
}

fn not_watched(error: &WatchError) -> ApiError {
    match error {
        WatchError::Policy(error) => policy_unavailable(error),
        WatchError::Bus(EventBusError::Pattern(error)) => {
            ApiError::unprocessable(error.to_string())
        }
        WatchError::Bus(EventBusError::TooManySubscribers { .. }) => ApiError::detail(
            StatusCode::TOO_MANY_REQUESTS,
            "too many watchers of this session",
        ),
    }
}

pub(super) async fn stream(
    State(state): State<AppState>,
    AuthPrincipal(principal): AuthPrincipal,
    PathId(id): PathId,
    mut query: QueryParams,
) -> Result<Response, ApiError> {
    let (types, pattern) = watch_filter(&mut query)?;
    state.readable_session(&principal, &id).await?;
    let slot = admit(&state, &principal)?;
    let watched = Watched::register(&state, &principal, &id);
    if state.authz.share_viewer_revoked(&principal, &id) {
        return Ok(respond(Body::from(REVOKED_ITEM)));
    }
    let Some(bus) = state.hub.event_bus() else {
        return Ok(respond(Body::empty()));
    };
    let types: Vec<&str> = types.iter().map(String::as_str).collect();
    let types = (!types.is_empty()).then_some(types.as_slice());
    let reader = BrowserConn::recipient(Some(state.hub_principal(&principal)));
    let events = state.hub.read_events(
        bus,
        &id,
        types,
        pattern.as_deref(),
        Some(&reader),
        Until::WorkerGone,
    );
    let events = events.await.map_err(|error| not_watched(&error))?;
    let (out, items) = mpsc::channel(1);
    let relay = Relay {
        principal,
        session_id: id,
        events,
        watched,
        out,
        _slot: slot,
        state,
    };
    tokio::spawn(relay.run());
    let items = stream::unfold(items, |mut items| async move {
        let item = items.recv().await?;
        Some((Ok::<Bytes, Infallible>(item), items))
    });
    Ok(respond(Body::from_stream(items)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(value: &Value) -> Event {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn an_event_is_one_line_of_pythons_json() {
        let sent = item(&event(
            &json!({"type": "term", "data": {"data": "a\n\u{e9}"}}),
        ));
        let expected = "data: {\"type\": \"term\", \"data\": {\"data\": \"a\\n\\u00e9\"}}\n\n";
        assert_eq!(sent, expected);
    }

    #[test]
    fn an_event_too_large_is_only_announced() {
        let huge = "x".repeat(MAX_EVENT_BYTES);
        let sent = item(&event(
            &json!({"type": "snapshot", "seq": 7, "screen": huge}),
        ));
        let expected =
            "data: {\"type\":\"event_too_large\",\"event_type\":\"snapshot\",\"seq\":7}\n\n";
        assert_eq!(sent, expected);
    }
}
