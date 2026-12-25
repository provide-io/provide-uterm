// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bounded downloads, and the `fetch` command.

use std::error::Error;
use std::io;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::{Client, Method, Response};
use tokio::fs::OpenOptions;
use tokio::io::AsyncReadExt;

use super::context::CommandOutput;
use super::dispatcher::error;
use super::output::{GREEN, RED, RESET, YELLOW};
use crate::pycompat::split_word;

/// The longest a `fetch` may take, body included.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest a `cast` or `render` download may take.
pub const MEDIA_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest file or body `cast` and `render` read.
pub const MAX_DOWNLOAD_BYTES: usize = 32 * 1024 * 1024;
/// The user agent requests carry.
pub const USER_AGENT: &str = "provide-uterm/1.0";

/// The most of a body `fetch` reads.
const FETCH_READ_BYTES: usize = 4096;
/// The most of a body `fetch` shows, in characters.
const FETCH_PREVIEW_CHARS: usize = 800;
/// What an unreadable file is opened with, so that opening a FIFO returns.
#[cfg(unix)]
const NONBLOCK: i32 = libc::O_NONBLOCK;

/// Why a `cast` or `render` source could not be read.
#[derive(Debug, thiserror::Error)]
pub(super) enum DownloadError {
    #[error("file not found: {0}")]
    FileNotFound(String),
    #[error("unsupported URL scheme (use http://, https://, or file://)")]
    Scheme,
    #[error("cannot fetch: HTTP Error {}: {}", .0.as_u16(), .0.canonical_reason().unwrap_or_default())]
    Status(reqwest::StatusCode),
    #[error("cannot fetch: larger than {} MiB", MAX_DOWNLOAD_BYTES >> 20)]
    TooLarge,
    #[error("cannot fetch: {0}")]
    File(#[from] io::Error),
    #[error("cannot fetch: {}", describe(.0))]
    Http(#[from] reqwest::Error),
    #[error("cannot fetch: TLS is unavailable: {0}")]
    Tls(String),
}

/// An HTTP error with its causes: its own text says only which stage failed.
/// The URL stays out, for it may hold a credential.
fn describe(error: &reqwest::Error) -> String {
    let mut text = if error.is_timeout() {
        "timed out".to_owned()
    } else if error.is_builder() {
        "invalid request".to_owned()
    } else {
        "request failed".to_owned()
    };
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}

/// The first `limit` bytes of a body.
async fn read_up_to(mut response: Response, limit: usize) -> reqwest::Result<Vec<u8>> {
    let mut body = Vec::new();
    while body.len() < limit {
        let Some(chunk) = response.chunk().await? else {
            break;
        };
        let wanted = chunk.len().min(limit - body.len());
        body.extend(chunk.iter().take(wanted));
    }
    Ok(body)
}

/// Reads a regular file of at most [`MAX_DOWNLOAD_BYTES`].
///
/// The check is made on the open file, so that a path that changes meanwhile
/// cannot make this read a device or wait on a FIFO.
async fn read_file(path: &str) -> Result<Vec<u8>, DownloadError> {
    let not_found = || DownloadError::FileNotFound(path.to_owned());
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(NONBLOCK);
    let file = options
        .open(path)
        .await
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => not_found(),
            _ => error.into(),
        })?;
    if !file.metadata().await?.is_file() {
        return Err(not_found());
    }
    let mut data = Vec::new();
    let limit = MAX_DOWNLOAD_BYTES as u64 + 1;
    file.take(limit).read_to_end(&mut data).await?;
    Ok(data)
}

/// The commands' HTTP client, built when first needed.
#[derive(Default)]
pub(super) struct Downloader {
    client: OnceLock<Client>,
}

impl Downloader {
    #[allow(
        clippy::disallowed_methods,
        reason = "what a shell user fetches is their own doing, as in the reference"
    )]
    fn client(&self) -> Result<&Client, DownloadError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        // The crate's one TLS configuration: the platform verifier over the
        // aws-lc-rs provider.
        let tls = crate::client::wsconn::tls_config()
            .map_err(|failure| DownloadError::Tls(failure.to_string()))?;
        let client = Client::builder()
            .tls_backend_preconfigured((*tls).clone())
            .user_agent(USER_AGENT)
            .connect_timeout(FETCH_TIMEOUT)
            .build()?;
        Ok(self.client.get_or_init(|| client))
    }

    /// The contents of an `http://`, `https://` or `file://` URL. A file URL's
    /// path is `path_of` what follows the scheme.
    pub(super) async fn read(
        &self,
        url: &str,
        path_of: impl FnOnce(&str) -> String,
    ) -> Result<Vec<u8>, DownloadError> {
        let data = if let Some(path) = url.strip_prefix("file://") {
            read_file(&path_of(path)).await?
        } else if url.starts_with("http://") || url.starts_with("https://") {
            let request = self.client()?.get(url).timeout(MEDIA_TIMEOUT);
            let response = request.send().await?;
            let status = response.status();
            if !status.is_success() {
                return Err(DownloadError::Status(status));
            }
            read_up_to(response, MAX_DOWNLOAD_BYTES + 1).await?
        } else {
            return Err(DownloadError::Scheme);
        };
        if data.len() > MAX_DOWNLOAD_BYTES {
            return Err(DownloadError::TooLarge);
        }
        Ok(data)
    }

    async fn request(
        &self,
        method: Method,
        url: &str,
        body: &str,
    ) -> Result<(u16, Vec<u8>), DownloadError> {
        let mut request = self.client()?.request(method, url).timeout(FETCH_TIMEOUT);
        if !body.is_empty() {
            request = request.body(body.to_owned());
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        Ok((status, read_up_to(response, FETCH_READ_BYTES).await?))
    }

    /// `fetch [-X METHOD] <url> [body]`.
    pub(super) async fn fetch_command(&self, arg: &str) -> CommandOutput {
        let (first, rest) = split_word(arg);
        let (method, target) = if first == "-X" {
            let (method, target) = split_word(rest);
            (method.to_uppercase(), target)
        } else {
            ("GET".to_owned(), arg)
        };
        let (url, body) = split_word(target);
        if url.is_empty() {
            return error("usage: fetch [-X METHOD] <url> [body]");
        }
        let Ok(method) = Method::from_bytes(method.as_bytes()) else {
            return error("invalid HTTP method");
        };
        match self.request(method, url, body).await {
            Ok((status, body)) => CommandOutput::text(&preview(status, &body)),
            Err(DownloadError::Http(failure)) => error(&describe(&failure)),
            Err(failure) => error(&failure.to_string()),
        }
    }
}

/// A status line, colored by its class, and the start of the body.
fn preview(status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let mut chars = text.chars();
    let shown: String = chars.by_ref().take(FETCH_PREVIEW_CHARS).collect();
    let shown = shown.replace('\n', "\r\n");
    let more = if chars.next().is_some() { " …" } else { "" };
    let color = match status {
        ..400 => GREEN,
        400..500 => YELLOW,
        500.. => RED,
    };
    format!("{color}HTTP {status}{RESET}\r\n{shown}{more}\r\n")
}
