// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The doors behind which something stays open, and what ends there.
//!
//! A socket is settled before anything goes out on it and closed with the
//! reason once it ends; [`WsSender`](super::super::WsSender) and
//! [`WsReader`](super::super::WsReader) do that. A request that waits is
//! answered as the next one would be, and an event stream says why it stops.

use std::convert::Infallible;
use std::future::{ready, Future};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::FromRequestParts;
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse as _, Response};
use futures_util::{stream, StreamExt as _};
use serde_json::json;

use super::super::error::ApiError;
use super::super::pathvalidate::is_valid_id;
use super::super::state::AppState;
use super::{Door, End, Open, Visitor};
use crate::hub::BrowserConn;
use crate::pycompat::{dumps, DumpsOptions};
use crate::serverauth::Principal;

/// The session and the door that a request for `path`, which is decoded, is at.
pub(in crate::server) fn door_of<'a>(
    is_websocket: bool,
    method: &Method,
    path: &'a str,
) -> Option<(&'a str, Door)> {
    let (id, door) = if is_websocket {
        socket(path)?
    } else if method == Method::GET {
        (request(path)?, Door::Reader)
    } else {
        return None;
    };
    is_valid_id(id).then_some((id, door))
}

fn socket(path: &str) -> Option<(&str, Door)> {
    if let Some(id) = path.strip_prefix("/tunnel/") {
        return Some((id, Door::Agent));
    }
    if let Some(rest) = path.strip_prefix("/ws/browser/") {
        return Some((rest.strip_suffix("/term")?, Door::Terminal));
    }
    Some((hijack(path, "gui/vnc")?, Door::Console))
}

/// What is answered bit by bit, or only once something happens.
fn request(path: &str) -> Option<&str> {
    let Some(rest) = path.strip_prefix("/api/sessions/") else {
        return hijack(path, "snapshot");
    };
    let (id, what) = rest.split_once('/')?;
    matches!(what, "events/stream" | "events/watch" | "snapshot").then_some(id)
}

/// The worker of `/worker/{worker_id}/hijack/{hijack_id}/{what}`.
fn hijack<'a>(path: &'a str, what: &str) -> Option<&'a str> {
    let (id, rest) = path.strip_prefix("/worker/")?.split_once('/')?;
    let (_, asked) = rest.strip_prefix("hijack/")?.split_once('/')?;
    (asked == what).then_some(id)
}

/// What a request counts as while it is answered, as an argument of the handler
/// of a door. Whoever has nothing to end is not there.
#[derive(Debug, Clone)]
pub(in crate::server) struct Visiting(Option<Arc<Open>>);

impl<S: Send + Sync> FromRequestParts<S> for Visiting {
    type Rejection = Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl std::future::Future<Output = Result<Self, Infallible>> {
        std::future::ready(Ok(Self(parts.extensions.get::<Arc<Open>>().cloned())))
    }
}

impl AppState {
    /// The caller, who is about to follow a session, as somebody the hub shows it to. They stay for as long as they may
    /// see as much.
    ///
    /// # Errors
    ///
    /// As [`ServerState::readable_session`](super::super::ServerState::readable_session).
    pub(in crate::server) async fn followed_session(
        &self,
        principal: &Principal,
        Visiting(visit): &Visiting,
        session_id: &str,
    ) -> Result<BrowserConn, ApiError> {
        let session = self.readable_session(principal, session_id).await?;
        let reader = self.reader(principal, &session).await;
        if let Some(visit) = visit {
            visit.note(|who| who.only_watches = Some(reader.socket().only_watches()));
        }
        Ok(reader)
    }
}

/// The last thing an event stream says.
fn last_event(end: &End) -> Option<Bytes> {
    let (_, reason) = end.cause.close();
    let event = json!({"type": end.cause.event()?, "reason": reason});
    let event = dumps(&event, &DumpsOptions::PYTHON_DEFAULT);
    Some(format!("data: {event}\n\n").into())
}

fn refusal(end: End) -> Response {
    let status = StatusCode::from_u16(end.status).unwrap_or(StatusCode::FORBIDDEN);
    ApiError::detail(status, end.detail).into_response()
}

/// Waits until `visit` has ended, which it is judged for as soon as something
/// changes: a request may wait for long without a word.
async fn over(visit: &Visitor) -> End {
    visit.unsettled().await;
    visit.settle().await;
    visit.ended().await
}

/// What `answer` comes to, unless `open` ends first. What is answered only
/// once it has ended is not shown.
pub(in crate::server) async fn guard(
    open: Arc<Open>,
    answer: impl Future<Output = Response>,
) -> Response {
    let response = tokio::select! {
        biased;
        end = over(&open) => return refusal(end),
        response = answer => response,
    };
    if response.status().as_u16() >= 400 {
        return response;
    }
    open.settle().await;
    if let Some(end) = open.end() {
        return refusal(end);
    }
    let kind = response.headers().get(CONTENT_TYPE);
    if !kind.is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream")) {
        return response;
    }
    response.map(|body| until_ended(open, body))
}

fn until_ended(open: Arc<Open>, body: Body) -> Body {
    let visitor = Visitor::clone(&open);
    let ended = Box::pin(async move {
        visitor.ended().await;
    });
    let items = body.into_data_stream().take_until(ended);
    // The last to go: until then it is one of those that are open.
    let farewell = stream::once(ready(()))
        .filter_map(move |()| ready(open.end().and_then(|end| last_event(&end)).map(Ok)));
    Body::from_stream(items.chain(farewell))
}

#[cfg(test)]
mod tests {
    use axum::http::Method;

    use super::{door_of, Door};

    #[test]
    fn every_door_is_known_and_nothing_else_is_one() {
        let id = "s-1_a";
        let sockets = [
            ("/ws/browser/s-1_a/term", Door::Terminal),
            ("/worker/s-1_a/hijack/0a-b/gui/vnc", Door::Console),
            ("/tunnel/s-1_a", Door::Agent),
        ];
        for (path, door) in sockets {
            assert_eq!(door_of(true, &Method::GET, path), Some((id, door)));
            assert_eq!(door_of(false, &Method::GET, path), None, "{path}");
        }
        for path in [
            "/api/sessions/s-1_a/events/stream",
            "/api/sessions/s-1_a/events/watch",
            "/api/sessions/s-1_a/snapshot",
            "/worker/s-1_a/hijack/0a-b/snapshot",
        ] {
            let door = door_of(false, &Method::GET, path);
            assert_eq!(door, Some((id, Door::Reader)), "{path}");
            assert_eq!(door_of(false, &Method::POST, path), None, "{path}");
            assert_eq!(door_of(true, &Method::GET, path), None, "{path}");
        }
        for path in [
            "/api/sessions/s-1_a/events",
            "/api/sessions/s-1_a",
            "/api/sessions//snapshot",
            "/worker/s-1_a/hijack/0a-b/events",
            "/worker/s-1_a/hijack/acquire",
            "/worker/s-1_a/snapshot",
        ] {
            assert_eq!(door_of(false, &Method::GET, path), None, "{path}");
        }
        for path in [
            "/ws/worker/s-1_a/term",
            "/ws/browser/s-1_a",
            "/tunnel/a/b",
            "/tunnel/",
        ] {
            assert_eq!(door_of(true, &Method::GET, path), None, "{path}");
        }
    }
}
