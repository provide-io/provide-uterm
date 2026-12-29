// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the shell asks of the web, and the `fetch` command.
//!
//! Every request of `fetch`, `render` and `cast` is made by [`Downloader`], and
//! [`Web`] sees every address before it is asked, that of a redirect too.

use std::error::Error;
use std::sync::OnceLock;
use std::time::Duration;

use percent_encoding::{percent_encode, AsciiSet, CONTROLS};
use reqwest::header::{self, LOCATION};
use reqwest::{redirect, Client, Method, Response, StatusCode};
use tokio::time::timeout;
use url::Url;

use super::context::CommandOutput;
use super::dispatcher::error;
use super::output::{GREEN, RED, RESET, YELLOW};
use super::web::Web;
use crate::pycompat::{split_scheme, split_word};

/// The longest a `fetch` may take, redirects and body included.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest `cast` and `render` may take to get their file.
pub const MEDIA_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest file `cast` and `render` read.
pub const MAX_DOWNLOAD_BYTES: usize = 32 * 1024 * 1024;
/// The user agent requests carry.
pub const USER_AGENT: &str = "provide-uterm/1.0";

/// The most redirects that are followed.
pub(super) const MAX_REDIRECTS: usize = 10;
/// The most of a body `fetch` reads.
const FETCH_READ_BYTES: usize = 4096;
/// The most of a body `fetch` shows, in characters.
const FETCH_PREVIEW_CHARS: usize = 800;
/// What a `Location` may hold and a URL may not, besides what is not ASCII.
const NO_URL: &AsciiSet = &CONTROLS.add(b' ');

/// Why there is no answer, or none of use.
#[derive(Debug, thiserror::Error)]
pub(super) enum RequestError {
    #[error("invalid method: {0}")]
    Method(String),
    #[error("unsupported URL scheme (use http:// or https://)")]
    Scheme,
    #[error("invalid URL: {0}")]
    Url(#[from] url::ParseError),
    #[error("invalid URL: it names no host")]
    NoHost,
    #[error("HTTP Error {}{}", .0.as_u16(), phrase(*.0))]
    Status(StatusCode),
    #[error("longer than {} MiB", MAX_DOWNLOAD_BYTES >> 20)]
    TooLong,
    #[error("too many redirects")]
    TooManyRedirects,
    #[error("timed out")]
    TimedOut,
    #[error("request failed{}", causes(.0))]
    Http(#[from] reqwest::Error),
    #[error("TLS is unavailable: {0}")]
    Tls(String),
    /// By the guard that the server handed in, in its words.
    #[error("{0}")]
    Refused(String),
}

fn phrase(status: StatusCode) -> String {
    let phrase = status.canonical_reason();
    phrase.map_or_else(String::new, |phrase| format!(": {phrase}"))
}

/// The causes of an HTTP error, whose own text says only which stage failed.
/// The URL stays out, for it may hold a credential.
fn causes(error: &reqwest::Error) -> String {
    let mut text = String::new();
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

/// `url`, if the shell may ask it.
fn allowed(url: &str) -> Result<Url, RequestError> {
    let (scheme, rest) = split_scheme(url);
    if !matches!(scheme.as_str(), "http" | "https") {
        return Err(RequestError::Scheme);
    }
    // The parser would take the path's first part for a host that is missing.
    let rest = rest.strip_prefix("//").ok_or(RequestError::NoHost)?;
    if rest.starts_with(['/', '\\']) {
        return Err(RequestError::NoHost);
    }
    Ok(Url::parse(url)?)
}

/// Where a response redirects to.
fn redirected(from: &Url, response: &Response) -> Result<Option<Url>, RequestError> {
    let is_redirect = matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308);
    let location = response.headers().get(LOCATION);
    let Some(location) = location.filter(|to| is_redirect && !to.is_empty()) else {
        return Ok(None);
    };
    let location = percent_encode(location.as_bytes(), NO_URL).to_string();
    allowed(from.join(&location)?.as_str()).map(Some)
}

/// The commands' HTTP client, built when first needed.
#[derive(Default)]
pub(super) struct Downloader {
    web: Web,
    client: OnceLock<Client>,
}

impl Downloader {
    pub(super) fn new(web: Web) -> Self {
        Self {
            web,
            client: OnceLock::new(),
        }
    }

    /// The client for one request.
    async fn client_for(&self, url: &Url) -> Result<Client, RequestError> {
        match self.web.guard() {
            Some(guard) => {
                let client = guard.client_for(url).await;
                client.map_err(RequestError::Refused)
            }
            None => self.client().cloned(),
        }
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "what a shell user fetches is their own doing, as in the reference"
    )]
    fn client(&self) -> Result<&Client, RequestError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        // The crate's one TLS configuration: the platform verifier over the
        // aws-lc-rs provider.
        let tls = crate::client::wsconn::tls_config()
            .map_err(|failure| RequestError::Tls(failure.to_string()))?;
        let client = Client::builder()
            .tls_backend_preconfigured((*tls).clone())
            .redirect(redirect::Policy::none())
            .build()?;
        Ok(self.client.get_or_init(|| client))
    }

    /// Asks `url`, and whatever it redirects to, for the first `max_bytes`.
    async fn ask(
        &self,
        mut method: Method,
        url: &str,
        mut body: Option<&str>,
        max_bytes: usize,
    ) -> Result<(StatusCode, Vec<u8>), RequestError> {
        let mut url = allowed(url)?;
        for _ in 0..=MAX_REDIRECTS {
            let client = self.client_for(&url).await?;
            let request = client.request(method.clone(), url.clone());
            let mut request = request.header(header::USER_AGENT, USER_AGENT);
            if let Some(body) = body {
                request = request.body(body.to_owned());
            }
            let response = request.send().await?;
            let status = response.status();
            let Some(next) = redirected(&url, &response)? else {
                return Ok((status, read_up_to(response, max_bytes).await?));
            };
            url = next;
            // After these two the same request is made again, body and all.
            if !matches!(status.as_u16(), 307 | 308) {
                body = None;
                if method != Method::HEAD {
                    method = Method::GET;
                }
            }
        }
        Err(RequestError::TooManyRedirects)
    }

    /// As [`Self::ask`], for no longer than `limit`, however slowly the answer
    /// comes.
    pub(super) async fn request(
        &self,
        method: &str,
        url: &str,
        body: Option<&str>,
        max_bytes: usize,
        limit: Duration,
    ) -> Result<(StatusCode, Vec<u8>), RequestError> {
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| RequestError::Method(method.to_owned()))?;
        let asking = self.ask(method, url, body, max_bytes);
        timeout(limit, asking)
            .await
            .unwrap_or(Err(RequestError::TimedOut))
    }

    /// The whole of a picture or a recording.
    pub(super) async fn read(&self, url: &str) -> Result<Vec<u8>, RequestError> {
        // One more than is allowed, to notice it.
        let most = MAX_DOWNLOAD_BYTES + 1;
        let (status, data) = self.request("GET", url, None, most, MEDIA_TIMEOUT).await?;
        if !status.is_success() {
            return Err(RequestError::Status(status));
        }
        if data.len() > MAX_DOWNLOAD_BYTES {
            return Err(RequestError::TooLong);
        }
        Ok(data)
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
        let body = Some(body).filter(|body| !body.is_empty());
        let answer = self.request(&method, url, body, FETCH_READ_BYTES, FETCH_TIMEOUT);
        match answer.await {
            Ok((status, body)) => CommandOutput::text(&preview(status.as_u16(), &body)),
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
