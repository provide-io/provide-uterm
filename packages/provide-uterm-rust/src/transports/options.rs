// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Connection parameters and their validation.

use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue, Uri};

use super::error::TransportError;
use super::net::join_host_port;
use crate::screen::decode_cp437;

/// Fallback terminal column count.
pub const DEFAULT_COLS: u16 = 80;
/// Fallback terminal row count.
pub const DEFAULT_ROWS: u16 = 25;
/// Fallback terminal type.
pub const DEFAULT_TERM: &str = "ANSI";
/// Fallback connection timeout.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Fallback bound on one `send`: how long a peer may refuse to read.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest accepted connect or write timeout.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Default bound on one incoming WebSocket message (the default of the Python
/// `websockets` client).
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Largest configurable bound on one WebSocket message, either direction.
pub const MAX_MESSAGE_BYTES_LIMIT: usize = 64 * 1024 * 1024;

const MAX_HOST_BYTES: usize = 255;
const MAX_TERM_BYTES: usize = 128;
const MAX_URL_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_HEADER_VALUE_BYTES: usize = 8 * 1024;
const MAX_KNOWN_HOSTS_FILES: usize = 16;
/// Most private keys one connection may try.
pub const MAX_PRIVATE_KEYS: usize = 16;
const MAX_PRIVATE_KEY_BYTES: usize = 64 * 1024;
const MAX_CREDENTIAL_BYTES: usize = 1024;

/// How the text of an incoming WebSocket TEXT frame becomes terminal bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextEncoding {
    /// One byte per code point, `?` above U+00FF. Byte-oriented BBS gateways
    /// put each terminal byte in the same-valued code point, hence the
    /// reference's default.
    #[default]
    Latin1,
    /// UTF-8, for terminal servers that speak Unicode.
    Utf8,
}

impl TextEncoding {
    /// Encodes `text`, replacing what the encoding cannot express.
    #[must_use]
    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Latin1 => text
                .chars()
                .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
                .collect(),
            Self::Utf8 => text.as_bytes().to_vec(),
        }
    }
}

/// What the payload of an incoming WebSocket BINARY frame is taken for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BinaryEncoding {
    /// Terminal bytes, passed on as they are.
    #[default]
    Raw,
    /// Code page 437, passed on as UTF-8. With [`TextEncoding::Utf8`] this
    /// makes one UTF-8 stream of both kinds of frame.
    Cp437,
}

impl BinaryEncoding {
    pub(super) fn decode(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Raw => data.to_vec(),
            Self::Cp437 => decode_cp437(data).into_bytes(),
        }
    }
}

/// WebSocket-specific options.
#[derive(Clone)]
pub struct WsOptions {
    /// When set and not empty, dialed verbatim instead of `wss://host:port`.
    pub url: Option<String>,
    /// The `Origin` header, for a server gating cross-origin upgrades.
    pub origin: Option<String>,
    /// Additional handshake headers.
    pub headers: Vec<(String, String)>,
    /// Sends terminal bytes in BINARY frames. The default is TEXT frames,
    /// since the text-based Cloudflare Worker drops binary ones.
    pub send_binary: bool,
    /// How incoming TEXT frames become bytes.
    pub text_encoding: TextEncoding,
    /// What incoming BINARY frames hold.
    pub binary_encoding: BinaryEncoding,
    /// Raised by the payload size of every message received, as it was on the
    /// wire.
    pub received_bytes: Option<Arc<AtomicU64>>,
    /// Bound on one incoming message; a larger one closes the connection.
    pub max_message_bytes: usize,
    /// PEM certificates to trust for `wss://` besides the platform's own, for
    /// a server with a private CA. Verification itself cannot be turned off.
    pub extra_roots_pem: Vec<u8>,
}

impl Default for WsOptions {
    fn default() -> Self {
        Self {
            url: None,
            origin: None,
            headers: Vec::new(),
            send_binary: false,
            text_encoding: TextEncoding::default(),
            binary_encoding: BinaryEncoding::default(),
            received_bytes: None,
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            extra_roots_pem: Vec::new(),
        }
    }
}

/// Header values and the URL's query string can carry credentials, so neither
/// is shown.
impl fmt::Debug for WsOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("WsOptions")
            .field("url", &self.url.as_deref().map(redact_url))
            .field("origin", &self.origin)
            .field("header_names", &names)
            .field("send_binary", &self.send_binary)
            .field("text_encoding", &self.text_encoding)
            .field("binary_encoding", &self.binary_encoding)
            .field("max_message_bytes", &self.max_message_bytes)
            .finish_non_exhaustive()
    }
}

impl WsOptions {
    /// The URL to dial: [`WsOptions::url`] if set, else `wss://host:port`.
    #[must_use]
    pub fn target_url(&self, host: &str, port: u16) -> String {
        match self.url.as_deref() {
            Some(url) if !url.is_empty() => url.to_owned(),
            _ => format!("wss://{}", join_host_port(host, port)),
        }
    }

    pub(super) fn has_url(&self) -> bool {
        self.url.as_deref().is_some_and(|url| !url.is_empty())
    }

    pub(super) fn validate(&self) -> Result<(), TransportError> {
        if self.max_message_bytes == 0 || self.max_message_bytes > MAX_MESSAGE_BYTES_LIMIT {
            return Err(TransportError::invalid(
                "ws.max_message_bytes",
                format!("must be between 1 and {MAX_MESSAGE_BYTES_LIMIT}"),
            ));
        }
        if let Some(url) = self.url.as_deref().filter(|url| !url.is_empty()) {
            validate_url(url)?;
        }
        if self.headers.len() > MAX_HEADERS {
            return Err(TransportError::invalid(
                "ws.headers",
                format!("more than {MAX_HEADERS} headers"),
            ));
        }
        self.parsed_headers().map(|_| ())
    }

    /// The handshake headers this caller adds, `Origin` last so that it wins.
    pub(super) fn parsed_headers(&self) -> Result<Vec<(HeaderName, HeaderValue)>, TransportError> {
        let origin = self
            .origin
            .iter()
            .filter(|origin| !origin.is_empty())
            .map(|origin| ("origin", origin.as_str()));
        self.headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .chain(origin)
            .map(|(name, value)| parse_header(name, value))
            .collect()
    }
}

/// Headers the handshake itself owns.
fn is_reserved_header(name: &str) -> bool {
    matches!(
        name,
        "host" | "upgrade" | "connection" | "content-length" | "transfer-encoding"
    ) || name.starts_with("sec-websocket-")
}

fn parse_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), TransportError> {
    let parsed = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| TransportError::invalid("ws.headers", format!("bad header name {name:?}")))?;
    if is_reserved_header(parsed.as_str()) {
        return Err(TransportError::invalid(
            "ws.headers",
            format!("{parsed} is set by the handshake"),
        ));
    }
    if value.len() > MAX_HEADER_VALUE_BYTES {
        return Err(TransportError::invalid(
            "ws.headers",
            format!("{parsed} is longer than {MAX_HEADER_VALUE_BYTES} bytes"),
        ));
    }
    let value = HeaderValue::from_str(value)
        .map_err(|_| TransportError::invalid("ws.headers", format!("bad value for {parsed}")))?;
    Ok((parsed, value))
}

fn validate_url(url: &str) -> Result<(), TransportError> {
    let bad = |reason: &str| TransportError::invalid("ws.url", reason);
    if url.len() > MAX_URL_BYTES {
        return Err(bad("too long"));
    }
    let uri: Uri = url.parse().map_err(|_| bad("not a valid URL"))?;
    if !matches!(uri.scheme_str(), Some("ws" | "wss")) {
        return Err(bad("the scheme must be ws or wss"));
    }
    let authority = uri.authority().ok_or_else(|| bad("no host"))?;
    if authority.as_str().contains('@') {
        return Err(bad("credentials belong in a header, not in the URL"));
    }
    if authority.host().is_empty() {
        return Err(bad("no host"));
    }
    Ok(())
}

/// `url` without its userinfo, query string and fragment, any of which can
/// carry a token. Safe to log.
pub(super) fn redact_url(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or_default();
    match base.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = match rest.split_once('/') {
                Some((authority, path)) => (authority, format!("/{path}")),
                None => (rest, String::new()),
            };
            let host = authority.rsplit('@').next().unwrap_or_default();
            format!("{scheme}://{host}{path}")
        }
        None => base.to_owned(),
    }
}

/// A private key for SSH public-key authentication.
#[derive(Clone, Default)]
pub struct SshKeyAuth {
    /// The key: OpenSSH, PKCS#8, PKCS#1 or SEC1 PEM.
    pub private_key_pem: Vec<u8>,
    /// Decrypts an encrypted key.
    pub passphrase: Option<String>,
}

impl fmt::Debug for SshKeyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SshKeyAuth([redacted])")
    }
}

/// SSH-specific options.
#[derive(Clone, Default)]
pub struct SshOptions {
    /// Login user.
    pub user: String,
    /// Password authentication, tried after the keys.
    pub password: Option<String>,
    /// Public-key authentication, each key tried in turn.
    pub keys: Vec<SshKeyAuth>,
    /// OpenSSH `known_hosts` files to verify the server against. With none,
    /// and no explicit opt-out below, `connect` refuses rather than trusting
    /// an unknown host.
    pub known_hosts_files: Vec<PathBuf>,
    /// Accepts any host key. An explicit opt-out for tests and throwaway
    /// hosts: the connection is then open to a man in the middle.
    pub insecure_skip_host_key_verify: bool,
}

impl fmt::Debug for SshOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshOptions")
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "[redacted]"))
            .field("keys", &self.keys)
            .field("known_hosts_files", &self.known_hosts_files)
            .field(
                "insecure_skip_host_key_verify",
                &self.insecure_skip_host_key_verify,
            )
            .finish()
    }
}

impl SshOptions {
    pub(super) fn password(&self) -> Option<&str> {
        self.password.as_deref().filter(|p| !p.is_empty())
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &SshKeyAuth> {
        self.keys.iter().filter(|k| !k.private_key_pem.is_empty())
    }

    pub(super) fn validate(&self) -> Result<(), TransportError> {
        if !self.insecure_skip_host_key_verify && self.known_hosts_files.is_empty() {
            return Err(TransportError::invalid(
                "ssh.known_hosts_files",
                "none given and insecure_skip_host_key_verify is not set \
                 (refusing to trust an unknown host)",
            ));
        }
        if self.known_hosts_files.len() > MAX_KNOWN_HOSTS_FILES {
            return Err(TransportError::invalid(
                "ssh.known_hosts_files",
                format!("more than {MAX_KNOWN_HOSTS_FILES} files"),
            ));
        }
        if self.user.is_empty()
            || self.user.len() > MAX_CREDENTIAL_BYTES
            || self.user.chars().any(char::is_control)
        {
            return Err(TransportError::invalid(
                "ssh.user",
                "must be a non-empty name",
            ));
        }
        if self.password().is_none() && self.keys().next().is_none() {
            return Err(TransportError::invalid(
                "ssh.password",
                "no authentication method (set a password or a key)",
            ));
        }
        if self
            .password()
            .is_some_and(|p| p.len() > MAX_CREDENTIAL_BYTES)
        {
            return Err(TransportError::invalid("ssh.password", "too long"));
        }
        if self.keys.len() > MAX_PRIVATE_KEYS {
            return Err(TransportError::invalid(
                "ssh.keys",
                format!("more than {MAX_PRIVATE_KEYS} keys"),
            ));
        }
        if self
            .keys()
            .any(|k| k.private_key_pem.len() > MAX_PRIVATE_KEY_BYTES)
        {
            return Err(TransportError::invalid("ssh.keys", "too long"));
        }
        Ok(())
    }
}

/// The parameters of one connection. Start from `default()` and set what
/// differs.
#[derive(Clone, Debug)]
pub struct ConnectOptions {
    /// Terminal width, for telnet NAWS and the SSH PTY.
    pub cols: u16,
    /// Terminal height.
    pub rows: u16,
    /// Terminal type, such as `ANSI` or `xterm-256color`.
    pub term: String,
    /// Bounds the whole opening: lookup, TCP, TLS, handshake, login, shell.
    pub timeout: Duration,
    /// Bounds one `send`. A peer that stops reading for this long is treated
    /// as gone and the connection is closed.
    pub write_timeout: Duration,
    /// WebSocket-specific options.
    pub ws: WsOptions,
    /// SSH-specific options.
    pub ssh: SshOptions,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            term: DEFAULT_TERM.to_owned(),
            timeout: DEFAULT_CONNECT_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            ws: WsOptions::default(),
            ssh: SshOptions::default(),
        }
    }
}

impl ConnectOptions {
    /// Checks the options every transport uses.
    pub(super) fn validate(&self) -> Result<(), TransportError> {
        validate_size(self.cols, self.rows)?;
        if self.term.is_empty()
            || self.term.len() > MAX_TERM_BYTES
            || !self.term.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(TransportError::invalid(
                "term",
                format!("must be 1 to {MAX_TERM_BYTES} printable ASCII characters"),
            ));
        }
        for (name, value) in [
            ("timeout", self.timeout),
            ("write_timeout", self.write_timeout),
        ] {
            if value.is_zero() || value > MAX_TIMEOUT {
                return Err(TransportError::invalid(
                    name,
                    format!("must be positive and at most {MAX_TIMEOUT:?}"),
                ));
            }
        }
        Ok(())
    }
}

/// A terminal has at least one cell.
pub(super) fn validate_size(cols: u16, rows: u16) -> Result<(), TransportError> {
    if cols == 0 {
        return Err(TransportError::invalid("cols", "must be at least 1"));
    }
    if rows == 0 {
        return Err(TransportError::invalid("rows", "must be at least 1"));
    }
    Ok(())
}

/// Checks a host and port before they are dialed or spliced into a URL.
pub(super) fn validate_target(host: &str, port: u16) -> Result<(), TransportError> {
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%');
    if host.is_empty() || host.len() > MAX_HOST_BYTES || !host.chars().all(allowed) {
        return Err(TransportError::invalid(
            "host",
            "must be a host name or an IP address",
        ));
    }
    if port == 0 {
        return Err(TransportError::invalid("port", "must be 1 to 65535"));
    }
    Ok(())
}

/// A zero-byte read cannot be told apart from the end of the stream.
pub(super) fn validate_max_bytes(max_bytes: usize) -> Result<(), TransportError> {
    if max_bytes == 0 {
        return Err(TransportError::invalid("max_bytes", "must be at least 1"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/options.rs"]
mod tests;
