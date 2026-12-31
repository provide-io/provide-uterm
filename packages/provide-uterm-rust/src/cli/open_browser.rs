// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm open` — open the local `/app/` dashboard with a one-time login ticket.
//!
//! Port of `provide.uterm.cli.open_browser`.

use std::net::IpAddr;
use std::process::{Command, Stdio};
use std::time::Duration;

use clap::Args;
use serde_json::Value;
use url::{Host, Url};

use super::{CliError, Console};
use crate::server::{is_loopback_ip, is_loopback_peer};
use crate::serverauth::read_dev_token;

/// Default loopback base URL of the running `uterm` server.
pub const DEFAULT_OPEN_URL: &str = "http://127.0.0.1:8780";

/// HTTP request timeout for minting a login ticket.
const TICKET_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Arguments of `uterm open`.
#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct OpenArgs {
    /// Loopback base URL of the running uterm server
    #[arg(long, default_value = DEFAULT_OPEN_URL)]
    pub url: String,
    /// Bearer token (defaults to reading the local dev token file)
    #[arg(long)]
    pub token: Option<String>,
    /// Print the one-time login URL without launching a browser
    #[arg(long, default_value_t = false)]
    pub no_browser: bool,
}

impl Default for OpenArgs {
    fn default() -> Self {
        Self {
            url: DEFAULT_OPEN_URL.to_owned(),
            token: None,
            no_browser: false,
        }
    }
}

/// Validates that `base_url` is an `http` or `https` URL targeting a loopback
/// host and returns the normalized base URL without trailing slashes.
///
/// # Errors
///
/// Returns [`CliError::Failed`] if `base_url` is malformed, uses a non-HTTP(S)
/// scheme, or targets a non-loopback host.
pub fn validate_loopback_url(base_url: &str) -> Result<String, CliError> {
    let invalid =
        || CliError::Failed("uterm open only supports plain loopback server URLs".to_owned());
    let parsed = Url::parse(base_url).map_err(|_| invalid())?;
    if base_url.contains(['\\', '?', '#', '@'])
        || base_url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }
    let valid_scheme = matches!(parsed.scheme(), "http" | "https");
    let loopback = match parsed.host() {
        Some(Host::Ipv4(ip)) => is_loopback_ip(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => is_loopback_ip(IpAddr::V6(ip)),
        Some(Host::Domain(domain)) => is_loopback_peer(domain),
        None => false,
    };
    if !valid_scheme || !loopback {
        return Err(invalid());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

fn ticket_path(value: &str) -> bool {
    value.starts_with('/')
        && !value.starts_with("//")
        && !value.contains('\\')
        && !value.chars().any(char::is_control)
}

/// Sends `POST /auth/ticket` to a loopback server and returns the full
/// one-time login URL.
///
/// # Errors
///
/// Returns [`CliError::Failed`] if the URL is non-loopback, the server is
/// unreachable, the server returns a non-2xx status, or the response omits the
/// ticket URL.
#[allow(
    clippy::disallowed_methods,
    reason = "local CLI client with a validated loopback origin, no proxy or redirects"
)]
pub async fn request_login_ticket(base_url: &str, token: &str) -> Result<String, CliError> {
    let root = validate_loopback_url(base_url)?;
    let tls = crate::client::wsconn::tls_config()
        .map_err(|error| CliError::Failed(format!("cannot initialize TLS client: {error}")))?;
    let client = reqwest::Client::builder()
        .tls_backend_preconfigured((*tls).clone())
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TICKET_REQUEST_TIMEOUT)
        .build()
        .map_err(|error| CliError::Failed(format!("cannot reach server at {base_url}: {error}")))?;
    let mut response = client
        .post(format!("{root}/auth/ticket"))
        .bearer_auth(token)
        .header("User-Agent", "uterm-open/1.0")
        .send()
        .await
        .map_err(|error| {
            CliError::Failed(format!(
                "cannot reach server at {base_url}: {}",
                error.without_url()
            ))
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(CliError::Failed(format!(
            "ticket request failed (HTTP {})",
            status.as_u16()
        )));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| CliError::Failed("cannot read ticket response".to_owned()))?
    {
        if chunk.len() > 4096 - body.len() {
            return Err(CliError::Failed("ticket response too large".to_owned()));
        }
        body.extend_from_slice(&chunk);
    }
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|error| CliError::Failed(format!("invalid ticket response: {error}")))?;
    let rel_url = payload
        .get("url")
        .and_then(Value::as_str)
        .filter(|value| ticket_path(value))
        .ok_or_else(|| CliError::Failed("server response missing ticket url".to_owned()))?;
    Ok(format!("{root}{rel_url}"))
}

fn open_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Executes `uterm open` — mints a one-time ticket and optionally opens the
/// default browser.
pub(super) async fn run_open(args: OpenArgs, console: &Console) -> Result<(), CliError> {
    let token = args
        .token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| read_dev_token(None).map(|secret| secret.expose().to_owned()))
        .unwrap_or_default();
    if token.is_empty() {
        return Err(CliError::Failed(
            "no dev token found; start `uterm server` or pass --token".to_owned(),
        ));
    }
    let login_url = request_login_ticket(&args.url, &token).await?;
    console.line(&login_url)?;
    if !args.no_browser {
        open_in_browser(&login_url);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn validates_loopback_urls() {
        assert_eq!(
            validate_loopback_url("http://127.0.0.1:8780/").unwrap(),
            "http://127.0.0.1:8780"
        );
        assert_eq!(
            validate_loopback_url("http://localhost:8780").unwrap(),
            "http://localhost:8780"
        );
        assert_eq!(
            validate_loopback_url("http://[::1]:8780").unwrap(),
            "http://[::1]:8780"
        );
        assert!(validate_loopback_url("https://example.com:8780").is_err());
        assert!(validate_loopback_url("http://198.51.100.1:8780").is_err());
        assert!(validate_loopback_url("ftp://127.0.0.1:8780").is_err());
        assert!(validate_loopback_url("not-a-url").is_err());
    }
}
