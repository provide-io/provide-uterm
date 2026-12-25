// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The UI's pages and assets, event streams and fan-out.
//!
//! Go: `routes_pages.go`, `ui.go`, `routes_sse.go`, `viewer_streams.go`,
//! `routes_fanout.go`.
//!
//! # Differences from the reference
//!
//! - A bad stream pattern is a 422 before the stream starts, where the
//!   reference breaks off a 200.
//! - An event stream ends after [`sse::IDLE_TIMEOUT`] without an event, when
//!   its client stops reading for [`sse::WRITE_TIMEOUT`], and when the server
//!   stops. An event over [`sse::MAX_EVENT_BYTES`] is replaced by a notice.
//! - A malformed fan-out body is a 422 `{"error": …}`, not a 500.
//! - Assets have an `ETag` but no `Last-Modified`, and ignore `Range`.
//! - Every `<` in a page's bootstrap data is escaped, not only that of `</`: a
//!   browser takes `<!--<script>` for the start of a nested script.

mod assets;
mod fanout;
mod pages;
mod sse;
pub(in crate::server) mod streams;
mod ui;

use std::sync::Arc;

use axum::routing::{delete, get, post, MethodRouter};

use self::pages::{page, Page};
use self::ui::Ui;
use super::routes::RouteGroup;
use super::state::AppState;
use crate::serverconfig::mount_prefix;

/// A configured path as a literal part of a route.
fn literal(path: &str) -> String {
    path.replace('{', "{{").replace('}', "}}")
}

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    let ui = Arc::new(Ui::load(&state.config, state.frontend_dir.as_deref()));
    let app = literal(mount_prefix(&state.config.ui.app_path));
    let show = |kind: Page| -> MethodRouter<AppState> {
        let ui = Arc::clone(&ui);
        get(move |state, principal, request| page(kind, Arc::clone(&ui), state, principal, request))
    };
    let mut group = RouteGroup::new(state)
        .route("/api/sessions/{session_id}/events/stream", get(sse::stream))
        .route("/api/fanout/groups", get(fanout::list).post(fanout::create))
        .route("/api/fanout/groups/{group_id}", delete(fanout::delete))
        .route("/api/fanout/groups/{group_id}/send", post(fanout::send))
        .route("/api/fanout/groups/{group_id}/grants", post(fanout::grant))
        .route(&format!("{app}/"), show(Page::Dashboard))
        .route(&format!("{app}/connect"), show(Page::Connect))
        .route(
            &format!("{app}/session/{{session_id}}"),
            show(Page::Session),
        )
        .route(
            &format!("{app}/operator/{{session_id}}"),
            show(Page::Operator),
        )
        .route(&format!("{app}/replay/{{session_id}}"), show(Page::Replay))
        .route(
            &format!("{app}/inspect/{{session_id}}"),
            show(Page::Inspect),
        );
    if state.frontend_dir.is_some() {
        let assets = literal(mount_prefix(&state.config.ui.assets_path));
        group = group.public(&format!("{assets}/{{*path}}"), get(assets::serve));
    }
    group
}
