// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Registering a tunnel with the server (`POST /api/tunnels`), and the small
//! things the `share`, `tunnel` and `inspect` commands resolve around it.

use std::fmt;
use std::io::Read as _;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::pycompat::{dumps_map, loads, DumpsOptions};

/// Largest token file or server response read.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// Most of an error response quoted back.
const MAX_DETAIL_CHARS: usize = 2048;
/// Bound on connecting to the server.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bound on the whole registration.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Errors registering a tunnel.
#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    /// The server URL is not `http://` or `https://`.
    #[error("server must be an http:// or https:// URL")]
    InvalidServer,
    /// The server could not be reached.
    #[error("cannot reach server: {0}")]
    Unreachable(String),
    /// The server refused.
    #[error("tunnel creation failed (HTTP {status}): {detail}")]
    Refused {
        /// The status code.
        status: u16,
        /// The start of the response body, control characters removed.
        detail: String,
    },
    /// The response is not a tunnel description.
    #[error("invalid tunnel response")]
    InvalidResponse,
}

/// The parts of a registration the commands use.
#[derive(Clone, Default, PartialEq)]
pub struct TunnelInfo {
    /// The tunnel's id.
    pub tunnel_id: String,
    /// The session's id.
    pub session_id: String,
    /// Link for viewers. Carries a token.
    pub share_url: String,
    /// Link for operators. Carries a token.
    pub control_url: String,
    /// Where the worker connects.
    pub ws_endpoint: String,
    /// The worker's bearer token.
    pub worker_token: String,
    /// Until when the links let somebody in, in epoch seconds.
    pub expires_at: Option<f64>,
}

impl fmt::Debug for TunnelInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Everything but the ids is, or carries, a credential.
        f.debug_struct("TunnelInfo")
            .field("tunnel_id", &self.tunnel_id)
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl TunnelInfo {
    /// `tunnel_id`, or `session_id` without one.
    #[must_use]
    pub fn resolved_tunnel_id(&self) -> &str {
        if self.tunnel_id.is_empty() {
            &self.session_id
        } else {
            &self.tunnel_id
        }
    }

    /// Reads a registration response: a JSON object whose known fields are
    /// strings, null or absent.
    #[must_use]
    pub fn parse(body: &[u8]) -> Option<Self> {
        let Ok(Value::Object(map)) = loads(std::str::from_utf8(body).ok()?) else {
            return None;
        };
        let field = |name: &str| match map.get(name) {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => None,
        };
        Some(Self {
            tunnel_id: field("tunnel_id")?,
            session_id: field("session_id")?,
            share_url: field("share_url")?,
            control_url: field("control_url")?,
            ws_endpoint: field("ws_endpoint")?,
            worker_token: field("worker_token")?,
            expires_at: map.get("expires_at").and_then(Value::as_f64),
        })
    }
}

pub(crate) fn expand_user(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
    match (home, path.strip_prefix('~')) {
        (Some(home), Some("")) => home.into(),
        (Some(home), Some(rest)) if rest.starts_with('/') => {
            PathBuf::from(home).join(rest.trim_start_matches('/'))
        }
        _ => path.into(),
    }
}

/// The bearer token: `token` if given, else the trimmed token file (`~`
/// expanded), else empty.
#[must_use]
pub fn read_tunnel_token(token: &str, token_file: &str) -> String {
    if !token.is_empty() || token_file.is_empty() {
        return token.to_owned();
    }
    let path = expand_user(token_file);
    if !path.is_file() {
        return String::new();
    }
    let mut text = String::new();
    let limit = u64::try_from(MAX_RESPONSE_BYTES).unwrap_or(u64::MAX);
    match std::fs::File::open(path).and_then(|f| f.take(limit).read_to_string(&mut text)) {
        Ok(_) => text.trim().to_owned(),
        Err(_) => String::new(),
    }
}

/// Makes a relative `ws_endpoint` absolute on the server's host, `http`
/// becoming `ws` and `https` `wss`.
#[must_use]
pub fn resolve_ws_endpoint(server: &str, ws_endpoint: &str) -> String {
    if !ws_endpoint.starts_with('/') {
        return ws_endpoint.to_owned();
    }
    let base = server
        .trim_end_matches('/')
        .replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1);
    format!("{base}{ws_endpoint}")
}

/// `--display-name`, or `user@hostname`.
#[must_use]
pub fn share_display_name(override_name: &str) -> String {
    if !override_name.is_empty() {
        return override_name.to_owned();
    }
    let user = ["LOGNAME", "USER", "LNAME", "USERNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "unknown".to_owned());
    #[cfg(unix)]
    let host = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    #[cfg(not(unix))]
    let host = std::env::var("COMPUTERNAME").unwrap_or_default();
    let host = if host.is_empty() { "localhost" } else { &host };
    format!("{user}@{host}")
}

/// Reads at most [`MAX_RESPONSE_BYTES`]; `None` if there is more.
async fn read_bounded(mut response: reqwest::Response) -> Result<Option<Vec<u8>>, RegisterError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| RegisterError::Unreachable(e.without_url().to_string()))?
    {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

/// Registers a tunnel described by `body`.
///
/// # Errors
///
/// [`RegisterError`] if the server is unreachable, refuses or answers with
/// something else.
#[allow(
    clippy::disallowed_methods,
    reason = "a client program: its user names the server"
)]
pub async fn create_tunnel(
    server: &str,
    body: &Map<String, Value>,
    token: &str,
    user_agent: &str,
) -> Result<TunnelInfo, RegisterError> {
    if !(server.starts_with("http://") || server.starts_with("https://")) {
        return Err(RegisterError::InvalidServer);
    }
    let unreachable = |e: reqwest::Error| RegisterError::Unreachable(e.without_url().to_string());
    let tls = crate::client::wsconn::tls_config()
        .map_err(|e| RegisterError::Unreachable(e.to_string()))?;
    let client = reqwest::Client::builder()
        .tls_backend_preconfigured((*tls).clone())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(unreachable)?;
    let mut request = client
        .post(format!("{}/api/tunnels", server.trim_end_matches('/')))
        .header("Content-Type", "application/json")
        .header("User-Agent", user_agent)
        .body(dumps_map(body, &DumpsOptions::PYTHON_DEFAULT));
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(unreachable)?;
    let status = response.status().as_u16();
    let body = read_bounded(response).await?;
    if !(200..300).contains(&status) {
        let detail = String::from_utf8_lossy(body.as_deref().unwrap_or_default())
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_DETAIL_CHARS)
            .collect();
        return Err(RegisterError::Refused { status, detail });
    }
    body.as_deref()
        .and_then(TunnelInfo::parse)
        .ok_or(RegisterError::InvalidResponse)
}
