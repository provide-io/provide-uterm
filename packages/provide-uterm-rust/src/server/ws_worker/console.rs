// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Opening the console a graphical target describes.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::Value;

use crate::graphical::{parse_litevirt_endpoint, parse_rfb_endpoint, Definition, Protocol};
use crate::gui::{GraphicalSession, MemoryGraphicalSession};
use crate::server::{log_info, ApiError};
use crate::serverauth::{
    assert_connector_target_allowed, assert_ip_allowed, Resolver as _, SystemResolver,
    EGRESS_RESOLVE_TIMEOUT_S,
};
use crate::vnc::{
    dial_litevirt, dial_rfb, LitevirtAiClient, LitevirtSecurity, RfbClient, RfbOptions, VncError,
    VncPassword,
};

// What a refused or failed attach is told. Fixed texts: the caller named a
// target, so which host and why describe the operator's network. The log has
// them.
const EGRESS_REFUSED: &str = "invalid endpoint: the target's host is not an allowed destination";
const RFB_FAILED: &str = "rfb connect failed: the console did not accept a session";
const LITEVIRT_FAILED: &str = "litevirt connect failed: the console did not accept a session";
const HANDSHAKE_FAILED: &str = "gui handshake failed: the console did not complete the handshake";

const LITEVIRT_READY: Duration = Duration::from_secs(15);

/// Connects to `target`.
pub(super) async fn open(
    target: &Definition,
    block_private: bool,
) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    let protocol = target.protocol.trim().to_lowercase();
    match Protocol::parse(&protocol) {
        Some(Protocol::Memory) => {
            let session = MemoryGraphicalSession::new(target.width.max(1), target.height.max(1));
            Ok(Arc::new(session))
        }
        Some(Protocol::Rfb) => rfb(target, block_private).await,
        Some(Protocol::Litevirt) => litevirt(target, block_private).await,
        _ => Err(ApiError::error(
            StatusCode::NOT_IMPLEMENTED,
            format!("graphical protocol not supported: {protocol}"),
        )),
    }
}

fn refused(target: &Definition, reason: &dyn std::fmt::Display) -> ApiError {
    log_info(&format!(
        "gui_attach_egress_blocked target={} reason={reason}",
        target.target_id
    ));
    ApiError::error(StatusCode::FORBIDDEN, EGRESS_REFUSED)
}

/// The addresses of `host`, every one of them allowed.
async fn approved(
    target: &Definition,
    host: &str,
    block_private: bool,
) -> Result<Vec<IpAddr>, ApiError> {
    let host = host.trim_matches(['[', ']']);
    assert_connector_target_allowed(host, block_private, &SystemResolver)
        .await
        .map_err(|error| refused(target, &error))?;
    // Looked up once more to know what to dial. A name that answers
    // differently now is judged by the new answer.
    let limit = Duration::from_secs(EGRESS_RESOLVE_TIMEOUT_S);
    let addresses = tokio::time::timeout(limit, SystemResolver.resolve(host))
        .await
        .map_err(|error| refused(target, &error))?
        .map_err(|error| refused(target, &error))?;
    for address in &addresses {
        assert_ip_allowed(&address.to_string(), block_private)
            .map_err(|error| refused(target, &error))?;
    }
    Ok(addresses)
}

async fn dial_any(
    addresses: &[IpAddr],
    port: u16,
    options: &RfbOptions,
) -> Result<RfbClient, VncError> {
    let mut last = VncError::Closed;
    for address in addresses {
        match dial_rfb(&address.to_string(), port, options).await {
            Ok(client) => return Ok(client),
            Err(error) => last = error,
        }
    }
    Err(last)
}

async fn rfb(
    target: &Definition,
    block_private: bool,
) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    let endpoint = parse_rfb_endpoint(target.endpoint.as_deref());
    let (host, port) = endpoint.map_err(|error| refused(target, &error))?;
    let addresses = approved(target, &host, block_private).await?;
    let secret = target.secret.as_deref().filter(|secret| !secret.is_empty());
    let options = RfbOptions {
        password: secret.map(|secret| VncPassword::new(secret.as_bytes())),
        ..RfbOptions::default()
    };
    match dial_any(&addresses, port, &options).await {
        Ok(client) => Ok(Arc::new(client)),
        Err(error) => {
            log_info(&format!(
                "gui_attach_rfb_failed target={} error={error}",
                target.target_id
            ));
            Err(ApiError::error(StatusCode::BAD_GATEWAY, RFB_FAILED))
        }
    }
}

async fn litevirt(
    target: &Definition,
    block_private: bool,
) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    let endpoint = parse_litevirt_endpoint(target.endpoint.as_deref());
    let (host, port) = endpoint.map_err(|error| refused(target, &error))?;
    approved(target, &host, block_private).await?;
    let insecure = target.config.get("insecure_no_tls") == Some(&Value::Bool(true));
    let security = if insecure {
        LitevirtSecurity::InsecureLoopback
    } else {
        LitevirtSecurity::Tls
    };
    let vm_name = target.config.get("vm_name").and_then(Value::as_str);
    let connect = async {
        let channel = dial_litevirt(&host, port, &security).await?;
        LitevirtAiClient::connect(channel, vm_name.unwrap_or_default()).await
    };
    let failed = |status, public: &'static str, error: &VncError| {
        log_info(&format!(
            "gui_attach_litevirt_failed target={} error={error}",
            target.target_id
        ));
        ApiError::error(status, public)
    };
    let client = connect
        .await
        .map_err(|error| failed(StatusCode::INTERNAL_SERVER_ERROR, LITEVIRT_FAILED, &error))?;
    let client = Arc::new(client);
    let running = Arc::clone(&client);
    // Ends when the console does or the session is closed.
    tokio::spawn(async move {
        let error = running.run_handshake_and_loop().await;
        log_info(&format!("gui_litevirt_ended reason={error}"));
    });
    if let Err(error) = client.wait_ready(LITEVIRT_READY).await {
        let _ = client.close();
        return Err(failed(StatusCode::BAD_GATEWAY, HANDSHAKE_FAILED, &error));
    }
    Ok(client)
}
