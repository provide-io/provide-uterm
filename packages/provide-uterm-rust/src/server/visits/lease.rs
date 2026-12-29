// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A lease that was taken over HTTP. It outlives the request, and ends with the
//! right that it was taken by.

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use super::super::auth::AuthPrincipal;
use super::super::routes_tunnels::ShareLink;
use super::super::state::AppState;
use super::super::ws_worker::end_lease;
use super::{Door, Lease, Visits, Who};
use crate::serverauth::Principal;

/// With what a request came, as an argument of its handler.
#[derive(Debug, Clone, Default)]
pub(in crate::server) struct Came {
    principal: Option<Arc<Principal>>,
    link_token: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for Came {
    type Rejection = Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl std::future::Future<Output = Result<Self, Infallible>> {
        let principal = parts.extensions.get::<AuthPrincipal>();
        let link = parts.extensions.get::<ShareLink>();
        std::future::ready(Ok(Self {
            principal: principal.map(|AuthPrincipal(principal)| Arc::clone(principal)),
            link_token: link.map(|link| link.token.clone()),
        }))
    }
}

impl From<Came> for Who {
    fn from(came: Came) -> Self {
        Self {
            principal: came.principal,
            link_token: came.link_token,
            ..Self::default()
        }
    }
}

impl Visits {
    /// Has the lease end when whoever took it, and came with `came`, may no
    /// longer drive the session.
    pub(in crate::server) fn watch_lease(
        self: &Arc<Self>,
        state: &AppState,
        worker_id: &str,
        hijack_id: &str,
        came: Came,
    ) {
        for other in self.of(worker_id) {
            if other.is_gone() {
                self.close(&other);
            }
        }
        let is_gone = {
            let (hub, worker_id) = (state.hub.clone(), worker_id.to_owned());
            let hijack_id = hijack_id.to_owned();
            move || !hub.check_hijack_valid(&worker_id, &hijack_id)
        };
        let of = Lease {
            hijack_id: hijack_id.to_owned(),
            is_gone: Box::new(is_gone),
        };
        let open = self.enter(worker_id, Door::Lease, came.into(), Some(of));
        let (state, worker_id) = (state.clone(), worker_id.to_owned());
        let hub = state.hub.clone();
        hub.spawn_background(async move {
            open.settle().await;
            // Something may have changed while the lease was being taken.
            open.change();
            tokio::select! {
                _ = open.ended() => {}
                () = open.closed() => return,
            }
            if let Some(Lease { hijack_id, .. }) = &open.lease {
                end_lease(&state, &worker_id, hijack_id).await;
            }
        });
    }

    /// Has the lease last as long as the sign-in of a request that uses it, if
    /// that is a newer one of whoever has the lease.
    ///
    /// From now on the lease is held with all that came with the request, which
    /// was let in to drive the session: a link that came with the sign-in
    /// before counts no more.
    pub(in crate::server) fn carry_over(&self, worker_id: &str, hijack_id: &str, came: &Came) {
        let Some(newer) = &came.principal else {
            return;
        };
        for visit in self.of(worker_id) {
            let is_it = visit
                .lease
                .as_ref()
                .is_some_and(|of| of.hijack_id == hijack_id);
            if !is_it {
                continue;
            }
            let mut who = super::lock(&visit.who);
            let is_newer = who
                .principal
                .as_ref()
                .is_some_and(|held| newer.outlasts(held));
            if is_newer {
                *who = came.clone().into();
                drop(who);
                visit.change();
            }
        }
    }
}
