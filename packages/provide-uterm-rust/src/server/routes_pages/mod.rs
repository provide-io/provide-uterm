// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The UI's pages and assets, event streams and fan-out.
//!
//! Go: `routes_pages.go`, `ui.go`, `routes_sse.go`, `viewer_streams.go`,
//! `routes_fanout.go`.
//!
//! # Differences from the reference
//!
//! - An event stream ends after [`sse::IDLE_TIMEOUT`] without an event, when
//!   its client stops reading for [`sse::WRITE_TIMEOUT`], and when the server
//!   stops. An event over [`sse::MAX_EVENT_BYTES`] is replaced by a notice.
//! - Assets have an `ETag` but no `Last-Modified`, and ignore `Range`.

mod assets;
mod fanout;
mod pages;
mod sse;
pub(in crate::server) mod streams;
mod terminal;
#[cfg(test)]
mod tests;
mod ui;

use std::sync::Arc;

use axum::response::Redirect;
use axum::routing::{delete, get, post, MethodRouter};

use self::pages::{page, Page};
pub(crate) use self::terminal::terminal_page;
use self::ui::Ui;
use super::routes::RouteGroup;
use super::state::AppState;
use crate::serverauth::gateway_pass::KEYS_PAGE;
use crate::serverconfig::mount_prefix;

/// A configured path as a literal part of a route.
fn literal(path: &str) -> String {
    path.replace('{', "{{").replace('}', "}}")
}

/// This group's routes.
pub(crate) fn routes(state: &AppState) -> RouteGroup {
    let ui = Arc::new(Ui::load(&state.config.ui, state.frontend_dir.as_deref()));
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
    if state.gateways.is_some() {
        let keys = format!("{app}/ssh-keys");
        if keys != KEYS_PAGE {
            // Relative, so that it holds behind a proxy that serves this below a
            // path.
            let there = mount_prefix(&state.config.ui.app_path);
            let there = format!("..{there}/ssh-keys");
            let moved = move || async move { Redirect::temporary(&there) };
            group = group.route(KEYS_PAGE, get(moved));
        }
        group = group.route(&keys, show(Page::SshKeys));
    }
    if state.frontend_dir.is_some() {
        let assets = literal(mount_prefix(&state.config.ui.assets_path));
        group = group.public(&format!("{assets}/{{*path}}"), get(assets::serve));
    }
    group
}
