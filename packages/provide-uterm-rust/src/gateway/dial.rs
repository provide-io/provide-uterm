// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Opening the WebSocket to the upstream.

use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::{connect_async_tls_with_config, Connector};

use super::{GatewayLimits, UpstreamOptions, WsConnectError};
use crate::client::wsconn::{parse_ws_url, ClientStream};
use crate::transports::ws_tls::client_config;

/// Dials `url` within the limits. Certificates are always verified.
pub(super) async fn dial(
    url: &str,
    options: &UpstreamOptions,
    limits: &GatewayLimits,
) -> Result<ClientStream, WsConnectError> {
    let uri = parse_ws_url(url)?;
    let secure = uri.scheme_str() == Some("wss");
    let request = uri
        .into_client_request()
        .map_err(|_| WsConnectError::InvalidUrl("malformed"))?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(limits.max_message_bytes))
        .max_frame_size(Some(limits.max_message_bytes));
    let connect = async {
        let connector = if secure {
            let roots = options.extra_roots_pem.clone();
            // Reads the platform's trust store.
            let config = tokio::task::spawn_blocking(move || client_config(&roots))
                .await
                .map_err(|error| WsConnectError::Failed(error.to_string()))?
                .map_err(|error| WsConnectError::Failed(error.to_string()))?;
            Connector::Rustls(config)
        } else {
            Connector::Plain
        };
        match connect_async_tls_with_config(request, Some(config), true, Some(connector)).await {
            Ok((stream, _)) => Ok(stream),
            Err(WsError::Http(response)) => {
                Err(WsConnectError::Refused(response.status().as_u16()))
            }
            Err(error) => Err(WsConnectError::Failed(error.to_string())),
        }
    };
    tokio::time::timeout(limits.connect_timeout, connect)
        .await
        .unwrap_or(Err(WsConnectError::Timeout))
}
