// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connectors that dial a remote host: telnet, SSH and WebSocket.
//!
//! The target is checked against [`peer`](super::peer) as it is dialed, a name
//! by every address it resolves to, and so is the address it reached: a name
//! that resolves to something else within the instant between the check and the
//! dialing is caught before anything is read from the connection.

use std::net::IpAddr;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use serde_json::{Map, Value};

use super::base::{Label, TransportConnector};
use super::config::{invalid, Config, MAX_TEXT_BYTES};
use super::peer::{check_peer, check_target};
use super::wsurl::{Credentials, WsUrl};
use super::{ConnectorError, EgressBlocked};
use crate::defaults::{SSH_REMOTE_PORT, TELNET_HOST, TELNET_REMOTE_PORT, WS_OPEN_TIMEOUT};
use crate::emulator::{Encoding, InvalidSize};
use crate::pycompat::str_repr;
use crate::termsession::{Options, SendEncoding, TransportSession};
use crate::transports::{
    load_ssh_key, BinaryEncoding, ConnectOptions, ConnectionTransport, SshKeyAuth, SshOptions,
    SshTransport, TelnetTransport, TextEncoding, TransportError, WebSocketTransport, WsOptions,
    MAX_PRIVATE_KEYS,
};

type Built = Result<TransportConnector, ConnectorError>;

const DEFAULT_SSH_USER: &str = "guest";

/// A transport that knows the address it reached.
pub(super) trait Dialer: ConnectionTransport + 'static {
    fn peer(&self) -> Option<IpAddr>;
}

impl Dialer for TelnetTransport {
    fn peer(&self) -> Option<IpAddr> {
        self.peer_ip()
    }
}

impl Dialer for SshTransport {
    fn peer(&self) -> Option<IpAddr> {
        self.peer_ip()
    }
}

impl Dialer for WebSocketTransport {
    fn peer(&self) -> Option<IpAddr> {
        self.peer_ip()
    }
}

/// Where to, how, and whether internal addresses are off limits.
pub(super) struct Target {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) options: ConnectOptions,
    pub(super) block_internal: bool,
    /// Why it cannot be dialed at all, if it cannot.
    pub(super) refusal: Option<&'static str>,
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
        if let Some(refusal) = self.refusal {
            return Err(TransportError::Other(refusal.to_owned()));
        }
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

/// A session with `target`, what it receives being drawn in
/// `receive_encoding`.
pub(super) fn session_with<T: Dialer>(
    transport: T,
    target: Arc<Target>,
    send_encoding: SendEncoding,
    receive_encoding: Encoding,
) -> Result<Arc<TransportSession>, InvalidSize> {
    let transport = Arc::new(transport);
    let dialed = Arc::clone(&transport);
    let options = Options {
        cols: target.options.cols,
        rows: target.options.rows,
        send_encoding,
        receive_encoding,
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
        refusal: None,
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
            Encoding::Cp437,
        )
    };
    Ok(TransportConnector::new(
        label,
        config.input_mode()?,
        Box::new(build),
    ))
}

pub(super) const SSH_KEYS: [&str; 11] = [
    "encoding",
    "host",
    "port",
    "username",
    "password",
    "client_keys",
    "client_key",
    "client_key_data",
    "client_key_path",
    "known_hosts",
    "insecure_no_host_check",
];

/// The private keys to log in with. Only keys themselves: text that is not one
/// may be the name of a file, which is not for a session's creator to have the
/// server read.
fn client_keys(config: &Config<'_>) -> Result<Vec<SshKeyAuth>, ConnectorError> {
    let listed = match config.get("client_keys") {
        Some(Value::Array(keys)) => keys.iter().collect(),
        Some(key) => vec![key],
        None => Vec::new(),
    };
    let listed = listed.into_iter().map(|key| ("client_keys", key));
    let single = ["client_key", "client_key_data"]
        .into_iter()
        .filter_map(|name| Some((name, config.get(name)?)));
    let mut keys = Vec::new();
    for (name, value) in listed.chain(single).filter(|(_, value)| !value.is_null()) {
        if keys.len() == MAX_PRIVATE_KEYS {
            return Err(invalid(format!(
                "ssh connector_config holds more than {MAX_PRIVATE_KEYS} client keys"
            )));
        }
        let key = value.as_str().filter(|text| text.len() <= MAX_TEXT_BYTES);
        let key = key.map(|text| SshKeyAuth {
            private_key_pem: text.as_bytes().to_vec(),
            passphrase: None,
        });
        let key = key.filter(|key| load_ssh_key(key).is_ok()).ok_or_else(|| {
            invalid(format!(
                "ssh connector_config.{name} must be private key material"
            ))
        })?;
        keys.push(key);
    }
    Ok(keys)
}

/// How to log in, and what to hold the host to.
pub(super) fn ssh_options(
    session_id: &str,
    host: &str,
    config: &Config<'_>,
) -> Result<SshOptions, ConnectorError> {
    if config.get("client_key_path").is_some() {
        return Err(invalid(
            "ssh connector_config.client_key_path is not supported",
        ));
    }
    let keys = client_keys(config)?;
    let known_hosts = config.text("known_hosts")?;
    // Only a real `true` turns the check off: any truthy value would include
    // the string "false". A file to check against is used all the same.
    let insecure = config.get("insecure_no_host_check") == Some(&Value::Bool(true));
    if known_hosts.is_none() && !insecure {
        return Err(invalid(format!(
            "ssh_connector requires known_hosts for session {} connecting to {host}; \
             set connector_config.known_hosts to a known_hosts file path, \
             or set insecure_no_host_check=true to disable host key verification",
            str_repr(session_id)
        )));
    }
    Ok(SshOptions {
        user: config
            .text("username")?
            .unwrap_or(DEFAULT_SSH_USER)
            .to_owned(),
        password: config.text("password")?.map(str::to_owned),
        keys,
        known_hosts_files: known_hosts.map(Into::into).into_iter().collect(),
        insecure_skip_host_key_verify: known_hosts.is_none(),
    })
}

pub(super) fn ssh_encoding(
    value: Option<&Value>,
) -> Result<(SendEncoding, Encoding), ConnectorError> {
    match value {
        None => Ok((SendEncoding::Utf8, Encoding::Utf8)),
        Some(Value::String(name)) if name == "utf-8" => Ok((SendEncoding::Utf8, Encoding::Utf8)),
        Some(Value::String(name)) if name == "cp437" => Ok((SendEncoding::Cp437, Encoding::Cp437)),
        _ => Err(invalid(
            "ssh connector_config.encoding must be 'utf-8' or 'cp437'",
        )),
    }
}

pub(super) fn ssh(session_id: &str, config: &Map<String, Value>) -> Built {
    let encoding = config.get("encoding");
    let config = Config::new("ssh", config, &with_common(&SSH_KEYS))?;
    let host = config.text("host")?.unwrap_or(TELNET_HOST);
    let (send, receive) = ssh_encoding(encoding)?;
    let ssh = ssh_options(session_id, host, &config)?;
    let user = ssh.user.clone();
    let port = config.number("port", SSH_REMOTE_PORT, u16::MAX)?;
    let target = Arc::new(Target {
        host: host.to_owned(),
        port,
        options: ConnectOptions {
            ssh,
            ..ConnectOptions::default()
        },
        block_internal: block_internal(&config)?,
        refusal: None,
    });
    let label = Label {
        session_id: session_id.to_owned(),
        kind: "ssh",
        upstream: vec![
            ("host", host.to_owned()),
            ("port", port.to_string()),
            ("user", user),
        ],
    };
    let build = move || session_with(SshTransport::new(), Arc::clone(&target), send, receive);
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
    websocket_to(session_id, &config, url)
}

/// The connector for `url`, checked already. A text frame is text and a binary
/// one CP437, so that a session is a stream of UTF-8.
pub(super) fn websocket_to(session_id: &str, config: &Config<'_>, url: WsUrl) -> Built {
    let (authorization, refusal) = match url.credentials {
        Credentials::None => (None, None),
        Credentials::Basic(value) => (Some(("Authorization".to_owned(), value)), None),
        Credentials::Incomplete => {
            let refusal = "websocket connector_config.url has a user name without a password";
            (None, Some(refusal))
        }
    };
    let received = Arc::new(AtomicU64::new(0));
    let target = Arc::new(Target {
        host: url.host,
        port: 0,
        options: ConnectOptions {
            timeout: std::time::Duration::from_secs_f64(WS_OPEN_TIMEOUT),
            ws: WsOptions {
                url: Some(url.dial),
                headers: authorization.into_iter().collect(),
                text_encoding: TextEncoding::Utf8,
                binary_encoding: BinaryEncoding::Cp437,
                received_bytes: Some(Arc::clone(&received)),
                ..WsOptions::default()
            },
            ..ConnectOptions::default()
        },
        block_internal: block_internal(config)?,
        refusal,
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
            Encoding::Utf8,
        )
    };
    let connector = TransportConnector::new(label, config.input_mode()?, Box::new(build));
    Ok(connector.counted_by(received))
}
