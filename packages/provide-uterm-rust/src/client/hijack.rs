// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The REST client's construction and request core.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Method, Url};
use serde_json::{json, Map, Value};

use super::sanitize::sanitize;
use super::secrets::Secrets;
use super::{
    is_safe_segment, timeout_in_range, warn, ApiError, ClientError, HttpRequest, HttpTransport,
    ReqwestTransport, TransportError, MAX_TIMEOUT,
};
use crate::pycompat::{dumps_map, loads, DumpsOptions};

const LOGGER: &str = "uterm.client.hijack";
const JSON_MEDIA_TYPE: HeaderValue = HeaderValue::from_static("application/json");

/// Request timeout when none is configured.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
/// Path prefix of the worker routes.
pub const DEFAULT_ENTITY_PREFIX: &str = "/worker";
/// Largest response body accepted when none is configured.
pub const DEFAULT_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Largest configurable response bound.
const MAX_RESPONSE_BYTES: usize = 256 * 1024 * 1024;

/// REST client for the hijack and session API.
///
/// Every method validates the ids it puts in a path, sends one request, and
/// returns the decoded body, or a [`ClientError`]. It is cheap to share by
/// reference between tasks.
///
/// ```no_run
/// # async fn example() -> Result<(), provide_uterm::client::ClientError> {
/// use provide_uterm::client::{AcquireOptions, HijackClient};
///
/// let client = HijackClient::builder("https://uterm.example")
///     .bearer_token("token")
///     .build()?;
/// let lease = client.acquire("worker-1", &AcquireOptions::default()).await?;
/// # Ok(()) }
/// ```
pub struct HijackClient {
    base: Url,
    entity_prefix: String,
    timeout: Duration,
    headers: HeaderMap,
    max_response_bytes: usize,
    secrets: Secrets,
    transport: Arc<dyn HttpTransport>,
}

/// Header values and the base URL's credentials are left out.
impl fmt::Debug for HijackClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HijackClient")
            .field("host", &self.base.host_str())
            .field("entity_prefix", &self.entity_prefix)
            .field("timeout", &self.timeout)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// Configures a [`HijackClient`]; every setting is checked by
/// [`build`](Self::build).
#[must_use]
pub struct HijackClientBuilder {
    base_url: String,
    entity_prefix: String,
    timeout: Duration,
    headers: Vec<(String, String)>,
    max_response_bytes: usize,
    transport: Option<Arc<dyn HttpTransport>>,
}

impl HijackClientBuilder {
    /// Sets the worker path prefix (default [`DEFAULT_ENTITY_PREFIX`]).
    pub fn entity_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.entity_prefix = prefix.into();
        self
    }

    /// Sets the request timeout (default [`DEFAULT_TIMEOUT`]).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Adds a header sent with every request.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sends `Authorization: Bearer <token>` with every request.
    pub fn bearer_token(self, token: &str) -> Self {
        self.header(AUTHORIZATION.as_str(), format!("Bearer {token}"))
    }

    /// Bounds the response body (default [`DEFAULT_RESPONSE_BYTES`]).
    pub fn max_response_bytes(mut self, limit: usize) -> Self {
        self.max_response_bytes = limit;
        self
    }

    /// Replaces the default [`ReqwestTransport`].
    pub fn transport(mut self, transport: impl HttpTransport + 'static) -> Self {
        self.transport = Some(Arc::new(transport));
        self
    }

    /// Validates the settings and builds the client.
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidParameter`] naming the setting that is wrong, or
    /// [`ClientError::Transport`] when TLS cannot be set up.
    pub fn build(self) -> Result<HijackClient, ClientError> {
        let base = parse_base_url(&self.base_url)?;
        let entity_prefix = self.entity_prefix.trim_end_matches('/');
        let segments_ok = entity_prefix.is_empty()
            || entity_prefix
                .strip_prefix('/')
                .is_some_and(|rest| rest.split('/').all(is_safe_segment));
        if !segments_ok {
            return Err(ClientError::parameter(
                "entity_prefix",
                "must be a path of plain segments",
            ));
        }
        if !timeout_in_range(self.timeout) {
            return Err(timeout_error("timeout"));
        }
        if !(1..=MAX_RESPONSE_BYTES).contains(&self.max_response_bytes) {
            return Err(ClientError::parameter(
                "max_response_bytes",
                format!("must be between 1 and {MAX_RESPONSE_BYTES}"),
            ));
        }
        let secrets = Secrets::collect(&self.base_url, &self.headers);
        let mut headers = HeaderMap::new();
        for (name, value) in self.headers {
            // The value may be a credential, so neither error repeats it.
            let name = HeaderName::try_from(name)
                .map_err(|_| ClientError::parameter("header", "malformed name"))?;
            let mut value = HeaderValue::try_from(value).map_err(|_| {
                ClientError::parameter("header", format!("{name} has a malformed value"))
            })?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        Ok(HijackClient {
            base,
            entity_prefix: entity_prefix.to_owned(),
            timeout: self.timeout,
            headers,
            max_response_bytes: self.max_response_bytes,
            secrets,
            transport: match self.transport {
                Some(transport) => transport,
                None => Arc::new(ReqwestTransport::new()?),
            },
        })
    }
}

fn timeout_error(name: &'static str) -> ClientError {
    ClientError::parameter(
        name,
        format!("must be positive and at most {}s", MAX_TIMEOUT.as_secs()),
    )
}

fn parse_base_url(text: &str) -> Result<Url, ClientError> {
    let invalid = |reason: String| ClientError::parameter("base_url", reason);
    let url = Url::parse(text.trim_end_matches('/')).map_err(|e| invalid(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("scheme must be http or https".into()));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("must not have a query or fragment".into()));
    }
    Ok(url)
}

/// Refuses a caller-built path that would leave the route it spells.
fn check_path(path: &str) -> Result<(), ClientError> {
    let route = path.split('?').next().unwrap_or_default();
    let traverses = route.split('/').any(|segment| {
        let plain = segment.to_ascii_lowercase().replace("%2e", ".");
        plain == "." || plain == ".."
    });
    let forged = path
        .chars()
        .any(|c| c.is_ascii_control() || c == '\\' || c == '#');
    if !path.starts_with('/') || traverses || forged {
        return Err(ClientError::parameter(
            "path",
            "must be an absolute path without dot segments",
        ));
    }
    Ok(())
}

/// Decodes a response body: one whole JSON value, or `{"raw": <text>}`.
fn decode_body(raw: &[u8]) -> Value {
    std::str::from_utf8(raw)
        .ok()
        .and_then(|text| loads(text).ok())
        .unwrap_or_else(|| json!({ "raw": String::from_utf8_lossy(raw) }))
}

/// A decoded query string, in order.
pub(super) type Query = Vec<(&'static str, String)>;

/// A request before the client's own settings are applied.
#[derive(Default)]
pub(super) struct Call {
    pub(super) method: Method,
    pub(super) path: String,
    pub(super) body: Option<Map<String, Value>>,
    pub(super) query: Query,
    /// Overrides the client's timeout.
    pub(super) timeout: Option<Duration>,
}

impl HijackClient {
    /// Starts configuring a client for the server at `base_url`, such as
    /// `https://uterm.example`.
    pub fn builder(base_url: impl Into<String>) -> HijackClientBuilder {
        HijackClientBuilder {
            base_url: base_url.into(),
            entity_prefix: DEFAULT_ENTITY_PREFIX.to_owned(),
            timeout: DEFAULT_TIMEOUT,
            headers: Vec::new(),
            max_response_bytes: DEFAULT_RESPONSE_BYTES,
            transport: None,
        }
    }

    /// A client with every default.
    ///
    /// # Errors
    ///
    /// As [`HijackClientBuilder::build`].
    pub fn new(base_url: impl Into<String>) -> Result<Self, ClientError> {
        Self::builder(base_url).build()
    }

    /// `<prefix>/<worker_id>`.
    pub(super) fn worker_path(&self, worker_id: &str) -> Result<String, ClientError> {
        let id = safe_id(worker_id, "worker_id")?;
        Ok(format!("{}/{id}", self.entity_prefix))
    }

    /// `<prefix>/<worker_id>/hijack/<hijack_id>`.
    pub(super) fn hijack_path(
        &self,
        worker_id: &str,
        hijack_id: &str,
    ) -> Result<String, ClientError> {
        let worker = self.worker_path(worker_id)?;
        Ok(format!(
            "{worker}/hijack/{}",
            safe_id(hijack_id, "hijack_id")?
        ))
    }

    /// Sends `call` and returns the decoded body of a 2xx answer. Of any other
    /// the body goes into the error, without this client's credentials.
    pub(super) async fn call(&self, call: Call) -> Result<Value, ClientError> {
        let Call {
            method,
            path,
            body,
            query,
            timeout,
        } = call;
        let request = self.build_request(&method, &path, body, &query, timeout)?;
        let timeout = request.timeout;
        // The deadline is enforced here too, whatever the transport does.
        let outcome = tokio::time::timeout(timeout, self.transport.execute(request))
            .await
            .unwrap_or(Err(TransportError::Timeout))
            .and_then(|response| {
                if response.body.len() > self.max_response_bytes {
                    return Err(TransportError::ResponseTooLarge(self.max_response_bytes));
                }
                Ok(response)
            });
        let route = path.split('?').next().unwrap_or_default();
        let context = [
            ("method", method.as_str().into()),
            ("path", Value::from(route)),
        ];
        let response = outcome.inspect_err(|error| {
            let error = ("error", error.to_string().into());
            warn(
                LOGGER,
                "HijackClient request failed",
                context.iter().cloned().chain([error]),
            );
        })?;
        let decoded = if (300..400).contains(&response.status) {
            // Not followed, and what it says is not handed on: it names where to
            // go instead, and that is not the server's to choose.
            json!({"error": format!("redirect refused: HTTP {}", response.status)})
        } else {
            decode_body(&response.body)
        };
        if (200..300).contains(&response.status) {
            return Ok(decoded);
        }
        // A refusal is logged and printed, and may echo the credential.
        let decoded = self.secrets.mask(decoded);
        let details = [
            ("status", response.status.into()),
            ("body", sanitize(&decoded)),
        ];
        warn(
            LOGGER,
            "HijackClient request failed",
            context.into_iter().chain(details),
        );
        Err(ApiError::new(response.status, decoded).into())
    }

    fn build_request(
        &self,
        method: &Method,
        path: &str,
        body: Option<Map<String, Value>>,
        query: &Query,
        timeout: Option<Duration>,
    ) -> Result<HttpRequest, ClientError> {
        check_path(path)?;
        let timeout = timeout.unwrap_or(self.timeout);
        if !timeout_in_range(timeout) {
            return Err(timeout_error("timeout"));
        }
        let base = self.base.as_str().trim_end_matches('/');
        let mut url = Url::parse(&format!("{base}{path}"))
            .map_err(|e| ClientError::parameter("path", e.to_string()))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut headers = HeaderMap::from_iter([(ACCEPT, JSON_MEDIA_TYPE)]);
        if body.is_some() {
            headers.insert(CONTENT_TYPE, JSON_MEDIA_TYPE);
        }
        for (name, value) in &self.headers {
            headers.insert(name.clone(), value.clone());
        }
        Ok(HttpRequest {
            method: method.clone(),
            url,
            headers,
            body: body.map(|map| dumps_map(&map, &DumpsOptions::WIRE).into_bytes()),
            timeout,
            max_response_bytes: self.max_response_bytes,
        })
    }

    /// As [`call`](Self::call), for an endpoint that answers an object. Any
    /// other value comes back as `{"raw": value}`.
    pub(super) async fn call_object(&self, call: Call) -> Result<Map<String, Value>, ClientError> {
        Ok(match self.call(call).await? {
            Value::Object(map) => map,
            other => Map::from_iter([("raw".to_owned(), other)]),
        })
    }
}

/// `value`, when it is one safe path segment.
pub(super) fn safe_id<'a>(value: &'a str, kind: &'static str) -> Result<&'a str, ClientError> {
    if is_safe_segment(value) {
        return Ok(value);
    }
    Err(ClientError::InvalidId {
        kind,
        value: value.to_owned(),
    })
}

/// `/api/sessions/<session_id>`.
pub(super) fn session_path(session_id: &str) -> Result<String, ClientError> {
    Ok(format!(
        "/api/sessions/{}",
        safe_id(session_id, "session_id")?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every case of the Go `TestDecodeBodyRejectsTrailingGarbage`.
    #[test]
    fn a_body_that_is_not_one_json_value_is_raw_text() {
        for raw in [
            "404 page not found\n",
            "405 Method Not Allowed",
            r#"{"detail":"nope"} and then some"#,
            "[1,2,3] trailing",
            "1 2",
            r#""ok" nope"#,
            "",
            "boom-text",
        ] {
            assert_eq!(decode_body(raw.as_bytes()), json!({ "raw": raw }));
        }
        assert_eq!(decode_body(b"\xff"), json!({ "raw": "\u{fffd}" }));
        // Deeper than the parser goes: text, not a crash.
        assert!(decode_body("[".repeat(100_000).as_bytes())
            .get("raw")
            .is_some());
    }

    #[test]
    fn a_whole_json_value_decodes_and_keeps_its_number_spelling() {
        let body = decode_body(br#"{"detail":"nope","n":7,"f":7.0}"#);
        assert_eq!(body["n"].to_string(), "7");
        assert_eq!(body["f"].to_string(), "7.0");
        assert_eq!(decode_body(b"  [1,2]\n"), json!([1, 2]));
    }

    #[test]
    fn a_built_path_cannot_leave_its_route() {
        for path in ["/api/custom", "/api/x?limit=1&q=a/../b", "/"] {
            assert!(check_path(path).is_ok(), "{path}");
        }
        for path in [
            "",
            "api",
            "@evil.example/x",
            "/api/../keys",
            "/api/%2E%2e/keys",
            "/api/.",
            "/api\\..\\keys",
            "/a\nb",
            "/a#b",
        ] {
            assert!(check_path(path).is_err(), "{path}");
        }
    }

    #[test]
    fn paths_validate_their_ids() {
        let client = HijackClient::new("http://test").unwrap();
        assert_eq!(client.worker_path("worker-1").unwrap(), "/worker/worker-1");
        assert_eq!(
            client.hijack_path("worker-1", "hj-2").unwrap(),
            "/worker/worker-1/hijack/hj-2"
        );
        assert_eq!(session_path("s1").unwrap(), "/api/sessions/s1");
        for (result, kind) in [
            (client.worker_path("../../api/keys"), "worker_id"),
            (client.hijack_path("a/b", "hj"), "worker_id"),
            (client.hijack_path("worker-1", "../x"), "hijack_id"),
            (session_path("../keys"), "session_id"),
            // Python's `$` lets this one through.
            (client.worker_path("w1\n"), "worker_id"),
        ] {
            let message = result.unwrap_err().to_string();
            assert!(
                message.starts_with(&format!("invalid {kind}: ")),
                "{message}"
            );
        }
    }
}
