// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `security.ushell_block_private_addresses`: where the commands of `ushell`
//! may go (`conformance/EGRESS_GUARD.md`, section 8).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use url::Url;

use super::routes_admin::WebhookGuard;
use crate::serverauth::{client_along, Egress, Resolver, Route, SystemResolver};
use crate::serverconfig::SecurityConfig;
use crate::shell::{Guard, Web, MEDIA_TIMEOUT};

#[cfg(test)]
mod tests;

/// The longest that finding the addresses of a name may take.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Says the same whether the address is internal or there is none: which of the
/// two would tell what names there are inside.
const REFUSED: &str =
    "the address is internal or cannot be found (security.ushell_block_private_addresses)";

/// What a `ushell` hosted under these settings reaches of the web, for its
/// [`ConnectorConfig`](crate::shell::ConnectorConfig).
#[must_use]
pub fn ushell_web(security: &SecurityConfig) -> Web {
    match Internet::new(security, Arc::new(SystemResolver)) {
        Some(internet) => Web::guarded(Arc::new(internet)),
        None => Web::default(),
    }
}

/// The rules of a webhook, with loopback refused.
struct Internet(WebhookGuard);

impl Internet {
    fn new(security: &SecurityConfig, resolver: Arc<dyn Resolver>) -> Option<Self> {
        let guard = || WebhookGuard {
            egress: Egress::new(resolver, security.egress_proxy_url.clone()),
            allow_loopback: false,
        };
        security
            .ushell_block_private_addresses
            .then(|| Self(guard()))
    }

    async fn route(&self, url: &Url) -> Result<Route, String> {
        let route = self.0.route(url.as_str(), RESOLVE_TIMEOUT).await;
        route.map_err(|_| REFUSED.to_owned())
    }
}

#[async_trait]
impl Guard for Internet {
    async fn client_for(&self, url: &Url) -> Result<Client, String> {
        let route = self.route(url).await?;
        // The shell has a limit of its own for each command, and none is longer.
        client_along(MEDIA_TIMEOUT, &route.way).map_err(|error| error.to_string())
    }
}
