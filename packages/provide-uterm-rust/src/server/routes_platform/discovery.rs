// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tells the external management tier that this server is alive. It says how
//! many sessions and workers there are, never which.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::pycompat::{dumps, DumpsOptions};
use crate::server::routes::BackgroundLoop;
use crate::server::{log_warn, AppState};
use crate::serverauth::{bearer_headers, HttpClient, WebhookError};

/// How long the registry may take to answer.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The one provider there is; any other name means none.
const WEBHOOK: &str = "webhook";
/// The shortest pause between two announcements, whatever is configured.
const MIN_INTERVAL: Duration = Duration::from_millis(10);

pub(super) fn heartbeat() -> BackgroundLoop {
    Arc::new(|state, mut stop| {
        Box::pin(async move {
            let governance = &state.config.governance;
            let url = governance.registry_webhook_url.as_deref();
            let Some(url) = url.filter(|url| !url.is_empty()) else {
                return;
            };
            if governance.discovery_provider != WEBHOOK {
                return;
            }
            let interval = Duration::try_from_secs_f64(governance.registry_webhook_interval_s);
            let interval = interval.unwrap_or(Duration::MAX).max(MIN_INTERVAL);
            let client = HttpClient::new(TIMEOUT, state.egress.clone());
            let announce = async {
                loop {
                    if let Err(error) = announce(&state, &client, url).await {
                        log_warn(&format!("node_registry_heartbeat_failed error={error}"));
                    }
                    tokio::time::sleep(interval).await;
                }
            };
            tokio::select! {
                _ = stop.wait_for(|stop| *stop) => {}
                () = announce => {}
            }
        })
    })
}

async fn announce(state: &AppState, client: &HttpClient, url: &str) -> Result<(), WebhookError> {
    let secret = state.config.governance.registry_webhook_secret.as_ref();
    let status = json!({
        "node_id": state.config.server.node_id,
        "active_sessions": state.hub.browser_count_total(),
        "worker_count": state.hub.registry().len(),
        "timestamp": state.clock.wall(),
    });
    let body = dumps(&status, &DumpsOptions::WIRE).into_bytes();
    client.post(url, bearer_headers(secret)?, body).await?;
    Ok(())
}
