// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connectors that dial a remote host: telnet, SSH and WebSocket.
//!
//! The target is checked against [`peer`](super::peer) as it is dialed, a name
//! by every address it resolves to. Telnet also checks the address it reached.
//! The SSH and WebSocket transports do not tell theirs, so a name that
//! resolves to something else within the instant between the check and the
//! dialing is not caught; the server's own check at creation has the same gap,
//! only longer. Dialing the checked address instead would undo TLS and host
//! key verification.

use std::net::IpAddr;
use std::sync::Arc;

use serde_json::{Map, Value};

use super::base::{Label, TransportConnector};
use super::config::{invalid, Config};
use super::peer::{check_peer, check_target};
use super::wsurl::WsUrl;
use super::{ConnectorError, EgressBlocked};
use crate::defaults::{SSH_REMOTE_PORT, TELNET_HOST, TELNET_REMOTE_PORT, WS_OPEN_TIMEOUT};
use crate::emulator::InvalidSize;
use crate::pycompat::str_repr;
use crate::termsession::{Options, SendEncoding, TransportSession};
use crate::transports::{
    ConnectOptions, ConnectionTransport, SshKeyAuth, SshOptions, SshTransport, TelnetTransport,
    TransportError, WebSocketTransport, WsOptions,
};

type Built = Result<TransportConnector, ConnectorError>;

const DEFAULT_SSH_USER: &str = "guest";

/// A transport that may know the address it reached.
pub(super) trait Dialer: ConnectionTransport + 'static {
    fn peer(&self) -> Option<IpAddr> {
        None
    }
}

impl Dialer for TelnetTransport {
    fn peer(&self) -> Option<IpAddr> {
        self.peer_ip()
    }
}

impl Dialer for SshTransport {}
impl Dialer for WebSocketTransport {}

/// Where to, how, and whether internal addresses are off limits.
pub(super) struct Target {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) options: ConnectOptions,
    pub(super) block_internal: bool,
}

impl Target {
    fn blocked(&self, blocked: EgressBlocked) -> TransportError {
        TransportError::Connect {
            target: self.host.clone(),
            source: blocked.into(),
        }
    }

    /// Connects, unless the target is off limits. A connection that reached
    /// such an address after all is closed before anything is read from it.
    pub(super) async fn dial(&self, transport: &impl Dialer) -> Result<(), TransportError> {
        check_target(&self.host, self.block_internal)
            .await
            .map_err(|blocked| self.blocked(blocked))?;
        self.dial_unchecked(transport).await
    }

    /// The part of [`dial`](Self::dial) after the name was checked.
    pub(super) async fn dial_unchecked(
        &self,
        transport: &impl Dialer,
    ) -> Result<(), TransportError> {
        transport
            .connect(&self.host, self.port, &self.options)
            .await?;
        let Some(peer) = transport.peer() else {
            return Ok(());
        };
        if let Err(blocked) = check_peer(&peer.to_string(), self.block_internal) {
            transport.disconnect().await?;
            return Err(self.blocked(blocked));
        }
        Ok(())
    }
}

/// A session with `target`, drawn in CP437 as the reference draws a remote
/// host's.
pub(super) fn session_with<T: Dialer>(
    transport: T,
    target: Arc<Target>,
    send_encoding: SendEncoding,
) -> Result<Arc<TransportSession>, InvalidSize> {
    let transport = Arc::new(transport);
    let dialed = Arc::clone(&transport);
    let options = Options {
        cols: target.options.cols,
        rows: target.options.rows,
        send_encoding,
        ..Options::default()
    };
    let connect = Box::new(move || {
        let (transport, target) = (Arc::clone(&dialed), Arc::clone(&target));
        Box::pin(async move { target.dial(&*transport).await }) as _
    });
    TransportSession::new(transport, connect, options).map(Arc::new)
}

/// The settings every remote connector has.
const COMMON_KEYS: [&str; 3] = [
    "input_mode",
    "hub_overlay",
    "block_private_connector_targets",
];

fn with_common(keys: &[&'static str]) -> Vec<&'static str> {
    [keys, &COMMON_KEYS].concat()
}

fn block_internal(config: &Config<'_>) -> Result<bool, ConnectorError> {
    // Checked though nothing is overlaid: a misspelt value is still wrong.
    config.flag("hub_overlay")?;
    config.flag("block_private_connector_targets")
}

pub(super) fn telnet(session_id: &str, config: &Map<String, Value>) -> Built {
    let config = Config::new("telnet", config, &with_common(&["host", "port"]))?;
    let host = config.text("host")?.unwrap_or(TELNET_HOST);
    let port = config.number("port", TELNET_REMOTE_PORT, u16::MAX)?;
    let target = Arc::new(Target {
        host: host.to_owned(),
        port,
        options: ConnectOptions::default(),
        block_internal: block_internal(&config)?,
    });
    let label = Label {
        session_id: session_id.to_owned(),
        kind: "telnet",
        upstream: vec![("host", host.to_owned()), ("port", port.to_string())],
    };
    let build = move || {
        session_with(
            TelnetTransport::new(),
            Arc::clone(&target),
            SendEncoding::Cp437,
        )
    };
    Ok(TransportConnector::new(
        label,
        config.input_mode()?,
        Box::new(build),
    ))
}

const SSH_KEYS: [&str; 9] = [
    "host",
    "port",
    "username",
    "password",
    "client_key",
    "client_key_data",
    "client_key_path",
    "known_hosts",
    "insecure_no_host_check",
];

pub(super) fn ssh(session_id: &str, config: &Map<String, Value>) -> Built {
    let config = Config::new("ssh", config, &with_common(&SSH_KEYS))?;
    if config.get("client_key_path").is_some() {
        return Err(invalid(
            "ssh connector_config.client_key_path is not supported",
        ));
    }
    let host = config.text("host")?.unwrap_or(TELNET_HOST);
    let known_hosts = config.text("known_hosts")?;
    // Only a real `true` turns the check off. The reference takes any truthy
    // value, so that the string "false" turns it off too.
    let insecure = config.get("insecure_no_host_check") == Some(&Value::Bool(true));
    if known_hosts.is_none() && !insecure {
        return Err(invalid(format!(
            "ssh_connector requires known_hosts for session {} connecting to {host}; \
             set connector_config.known_hosts to a known_hosts file path, \
             or set insecure_no_host_check=true to disable host key verification",
            str_repr(session_id)
        )));
    }
    let port = config.number("port", SSH_REMOTE_PORT, u16::MAX)?;
    let user = config.text("username")?.unwrap_or(DEFAULT_SSH_USER);
    // The key itself, never the name of a file holding one.
    let key = match config.text("client_key")? {
        Some(key) => Some(key),
        None => config.text("client_key_data")?,
    };
    let ssh = SshOptions {
        user: user.to_owned(),
        password: config.text("password")?.map(str::to_owned),
        key: key.map(|key| SshKeyAuth {
            private_key_pem: key.as_bytes().to_vec(),
            passphrase: None,
        }),
        known_hosts_files: known_hosts.map(Into::into).into_iter().collect(),
        insecure_skip_host_key_verify: insecure,
    };
    let target = Arc::new(Target {
        host: host.to_owned(),
        port,
        options: ConnectOptions {
            ssh,
            ..ConnectOptions::default()
        },
        block_internal: block_internal(&config)?,
    });
    let label = Label {
        session_id: session_id.to_owned(),
        kind: "ssh",
        upstream: vec![
            ("host", host.to_owned()),
            ("port", port.to_string()),
            ("user", user.to_owned()),
        ],
    };
    let build = move || session_with(SshTransport::new(), Arc::clone(&target), SendEncoding::Utf8);
    Ok(TransportConnector::new(
        label,
        config.input_mode()?,
        Box::new(build),
    ))
}

pub(super) fn websocket(session_id: &str, config: &Map<String, Value>) -> Built {
    let config = Config::new("websocket", config, &with_common(&["url"]))?;
    let url = match config.get("url") {
        None => return Err(invalid("websocket connector requires connector_config.url")),
        // Told apart from none, as in the reference.
        Some(_) => WsUrl::parse(config.text("url")?.unwrap_or_default())?,
    };
    let authorization = url
        .authorization
        .map(|value| ("Authorization".to_owned(), value));
    let target = Arc::new(Target {
        host: url.host,
        port: 0,
        options: ConnectOptions {
            timeout: std::time::Duration::from_secs_f64(WS_OPEN_TIMEOUT),
            ws: WsOptions {
                url: Some(url.dial),
                headers: authorization.into_iter().collect(),
                ..WsOptions::default()
            },
            ..ConnectOptions::default()
        },
        block_internal: block_internal(&config)?,
    });
    let label = Label {
        session_id: session_id.to_owned(),
        kind: "websocket",
        upstream: vec![("url", url.shown)],
    };
    let build = move || {
        session_with(
            WebSocketTransport::new(),
            Arc::clone(&target),
            SendEncoding::Utf8,
        )
    };
    Ok(TransportConnector::new(
        label,
        config.input_mode()?,
        Box::new(build),
    ))
}
