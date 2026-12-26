// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reverse proxy of `uterm inspect`: report the request, optionally hold it
//! for a decision, forward it to the local target and report the answer.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderMap, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Map, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::http_proxy::{
    decoded, encode_body, format_log_line, forwarded_request_headers, printable, HopByHop,
};
use super::inspect::{now, InspectError, InspectSession};
use super::intercept::{Action, Decision};
use crate::pycompat::{round_to, DumpsOptions};

/// Bounds of the reverse proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyLimits {
    /// Largest request or response body buffered.
    pub max_body_bytes: usize,
    /// Most connections served at once.
    pub max_connections: usize,
    /// Time a client has to send its request headers.
    pub header_timeout: Duration,
    /// Time a client has to send its request body.
    pub body_timeout: Duration,
    /// Time to connect to the target (the reference's HTTP default).
    pub connect_timeout: Duration,
    /// Longest silence from the target (the reference's HTTP default).
    pub read_timeout: Duration,
    /// Time in-flight requests get at shutdown.
    pub shutdown_grace: Duration,
}

impl Default for ProxyLimits {
    fn default() -> Self {
        Self {
            max_body_bytes: 64 << 20,
            max_connections: 256,
            header_timeout: Duration::from_secs(30),
            body_timeout: Duration::from_secs(60),
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(5),
            shutdown_grace: Duration::from_secs(5),
        }
    }
}

impl ProxyLimits {
    pub(super) fn validate(self) -> Result<Self, InspectError> {
        if self.max_body_bytes == 0 || self.max_body_bytes > 1 << 30 {
            return Err(InspectError::InvalidLimit("max_body_bytes"));
        }
        if self.max_connections == 0 || self.max_connections > 65_536 {
            return Err(InspectError::InvalidLimit("max_connections"));
        }
        let day = Duration::from_secs(86_400);
        for (name, value) in [
            ("header_timeout", self.header_timeout),
            ("body_timeout", self.body_timeout),
            ("connect_timeout", self.connect_timeout),
            ("read_timeout", self.read_timeout),
            ("shutdown_grace", self.shutdown_grace),
        ] {
            if value.is_zero() || value > day {
                return Err(InspectError::InvalidLimit(name));
            }
        }
        Ok(self)
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "a client program: its user names the upstream"
    )]
    pub(super) fn upstream_client(self) -> Result<reqwest::Client, InspectError> {
        let tls = crate::client::wsconn::tls_config()
            .map_err(|e| InspectError::Upstream(e.to_string()))?;
        reqwest::Client::builder()
            .tls_backend_preconfigured((*tls).clone())
            .connect_timeout(self.connect_timeout)
            .read_timeout(self.read_timeout)
            .redirect(reqwest::redirect::Policy::none())
            // The target is always loopback: never through a proxy.
            .no_proxy()
            .http1_only()
            .build()
            .map_err(|e| InspectError::Upstream(e.to_string()))
    }
}

type Reply = Response<Full<Bytes>>;

fn plain(status: StatusCode, body: impl Into<Bytes>) -> Reply {
    let mut reply = Response::new(Full::new(body.into()));
    *reply.status_mut() = status;
    reply.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain"),
    );
    reply
}

/// Last value wins, as the reference's dict of request headers does.
fn last_values(headers: &HeaderMap) -> BTreeMap<String, Vec<u8>> {
    headers
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.as_bytes().to_vec()))
        .collect()
}

fn text(value: &[u8]) -> String {
    String::from_utf8_lossy(value).into_owned()
}

fn event(kind: &str, rid: &str) -> Map<String, Value> {
    let mut event = Map::new();
    event.insert("type".to_owned(), kind.into());
    event.insert("id".to_owned(), rid.into());
    event.insert("ts".to_owned(), now().into());
    event
}

struct Upstream {
    method: Method,
    /// Path and query as received.
    target: String,
    /// The path alone, for the log.
    path: String,
    rid: String,
    headers: BTreeMap<String, Vec<u8>>,
    /// Headers of the client's connection, whatever became of `Connection`.
    hop: HopByHop,
    body: Bytes,
}

impl InspectSession {
    async fn handle(&self, request: Request<Incoming>, stop: watch::Receiver<bool>) -> Reply {
        let (head, body) = request.into_parts();
        let path = printable(head.uri.path().as_bytes());
        if head.method == Method::CONNECT || !path.starts_with('/') {
            return plain(StatusCode::BAD_REQUEST, "Unsupported request");
        }
        let limited = Limited::new(body, self.limits.max_body_bytes).collect();
        let body = match timeout(self.limits.body_timeout, limited).await {
            Ok(Ok(body)) => body.to_bytes(),
            Ok(Err(_)) => return plain(StatusCode::PAYLOAD_TOO_LARGE, "Request body refused"),
            Err(_) => return plain(StatusCode::REQUEST_TIMEOUT, "Request body timed out"),
        };
        let query = head.uri.query().filter(|q| !q.is_empty());
        let target = query.map_or_else(|| path.clone(), |q| format!("{path}?{q}"));
        let headers = last_values(&head.headers);
        let rid = self.next_rid();

        // Registered before the request is announced, so an answer cannot
        // arrive ahead of the wait.
        let held =
            (self.gate.enabled() && self.gate.inspect_enabled()).then(|| self.gate.register(&rid));

        if self.gate.inspect_enabled() {
            let mut event = event("http_req", &rid);
            event.insert("method".to_owned(), head.method.as_str().into());
            event.insert("url".to_owned(), target.as_str().into());
            let shown: Map<String, Value> = headers
                .iter()
                .map(|(k, v)| (k.clone(), text(v).into()))
                .collect();
            let content_type = headers.get("content-type").map(|v| text(v));
            event.insert("headers".to_owned(), shown.into());
            event.insert("intercepted".to_owned(), held.is_some().into());
            event.extend(encode_body(&body, content_type.as_deref().unwrap_or("")));
            self.send_http(&event, DumpsOptions::COMPACT).await;
            let line = format_log_line(head.method.as_str(), &path, None, None, body.len());
            self.log_line(&line).await;
        }

        let mut forward = Upstream {
            target,
            path,
            headers,
            hop: HopByHop::of(&head.headers),
            body,
            method: head.method,
            rid,
        };
        forward.headers.remove("host");

        if let Some(held) = held {
            let mut stop = stop;
            let cancelled = async move {
                let _ = stop.wait_for(|s| *s).await;
            };
            let Decision {
                action,
                headers,
                body,
            } = held.wait_or(cancelled).await;
            match action {
                Action::Drop => return self.dropped(&forward.rid).await,
                Action::Modify => {
                    if let Some(headers) = headers {
                        forward.headers = headers
                            .into_iter()
                            .map(|(k, v)| (k, v.into_bytes()))
                            .collect();
                    }
                    if let Some(body) = body {
                        forward.body = body.into();
                    }
                }
                Action::Forward => {}
            }
        }
        self.forward(forward).await
    }

    async fn dropped(&self, rid: &str) -> Reply {
        let mut event = event("http_res", rid);
        event.insert("status".to_owned(), 502.into());
        event.insert("status_text".to_owned(), "Dropped".into());
        event.insert("headers".to_owned(), Map::new().into());
        event.insert("body_size".to_owned(), 0.into());
        event.insert("duration_ms".to_owned(), 0.into());
        self.send_http(&event, DumpsOptions::COMPACT).await;
        plain(StatusCode::BAD_GATEWAY, "Request dropped by interceptor")
    }

    /// Sends the request to the target and buffers its answer.
    async fn exchange(
        &self,
        request: &Upstream,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), String> {
        let mut headers = forwarded_request_headers(&request.headers, &request.hop)?;
        // What is reported is what was said, so ask for it unencoded.
        headers.insert(
            hyper::header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        let url = format!("http://127.0.0.1:{}{}", self.target_port, request.target);
        let mut response = self
            .upstream
            .request(request.method.clone(), url)
            .headers(headers)
            .body(request.body.clone())
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let status = response.status();
        let headers = response.headers().clone();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| e.without_url().to_string())?
        {
            if chunk.len() > self.limits.max_body_bytes.saturating_sub(body.len()) {
                return Err("response body too large".to_owned());
            }
            body.extend_from_slice(&chunk);
        }
        // A body may be large, and take its time to decode.
        let limit = self.limits.max_body_bytes;
        let (headers, body) = tokio::task::spawn_blocking(move || decoded(headers, body, limit))
            .await
            .map_err(|e| e.to_string())??;
        Ok((status, headers, body))
    }

    async fn forward(&self, request: Upstream) -> Reply {
        let start = Instant::now();
        let (status, headers, body) = match self.exchange(&request).await {
            Ok(answer) => answer,
            Err(e) => return plain(StatusCode::BAD_GATEWAY, format!("Bad Gateway: {e}")),
        };
        let duration_ms = start.elapsed().as_secs_f64() * 1000.0;

        if self.gate.inspect_enabled() {
            let mut event = event("http_res", &request.rid);
            event.insert("status".to_owned(), status.as_u16().into());
            event.insert(
                "status_text".to_owned(),
                status.canonical_reason().unwrap_or("").into(),
            );
            let mut shown = Map::new();
            for name in headers.keys() {
                let values: Vec<String> = headers
                    .get_all(name)
                    .iter()
                    .map(|v| text(v.as_bytes()))
                    .collect();
                shown.insert(name.as_str().to_owned(), values.join(", ").into());
            }
            event.insert("headers".to_owned(), shown.into());
            event.insert("duration_ms".to_owned(), round_to(duration_ms, 1).into());
            let content_type = headers
                .get(hyper::header::CONTENT_TYPE)
                .map(|v| text(v.as_bytes()));
            event.extend(encode_body(&body, content_type.as_deref().unwrap_or("")));
            self.send_http(&event, DumpsOptions::COMPACT).await;
            let line = format_log_line(
                request.method.as_str(),
                &request.path,
                Some(status.as_u16()),
                Some(duration_ms),
                body.len(),
            );
            self.log_line(&line).await;
        }

        // A HEAD or 304 answer states the length of a body it does not carry.
        let bodiless = request.method == Method::HEAD || status == StatusCode::NOT_MODIFIED;
        let mut reply = Response::new(Full::new(Bytes::from(body)));
        *reply.status_mut() = status;
        let hop = HopByHop::of(&headers);
        for (name, value) in &headers {
            let is_length = name == hyper::header::CONTENT_LENGTH && !bodiless;
            if !is_length && !hop.contains(name) {
                reply.headers_mut().append(name, value.clone());
            }
        }
        reply
    }

    async fn connection(self: Arc<Self>, stream: TcpStream, stop: watch::Receiver<bool>) {
        let session = Arc::clone(&self);
        let requests_stop = stop.clone();
        let service = service_fn(move |request| {
            let session = Arc::clone(&session);
            let stop = requests_stop.clone();
            async move { Ok::<_, Infallible>(session.handle(request, stop).await) }
        });
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(self.limits.header_timeout)
            // A client that is done sending still waits for its answer.
            .half_close(true)
            .serve_connection(TokioIo::new(stream), service);
        let mut connection = std::pin::pin!(connection);
        let mut stop = stop;
        // A connection that breaks is the client's affair.
        tokio::select! {
            _ = connection.as_mut() => return,
            _ = stop.wait_for(|s| *s) => {}
        }
        connection.as_mut().graceful_shutdown();
        let _ = connection.await;
    }

    /// Serves the proxy on `listener` (bind it to loopback) and applies browser
    /// actions, until the tunnel ends or `shutdown` completes.
    ///
    /// # Errors
    ///
    /// [`InspectError::Lost`] once the tunnel has ended, or
    /// [`InspectError::Accept`] if the listener keeps failing.
    pub async fn serve(
        self: Arc<Self>,
        listener: TcpListener,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), InspectError> {
        let (stop, stopped) = watch::channel(false);
        let permits = Arc::new(Semaphore::new(self.limits.max_connections));
        let mut connections = JoinSet::new();
        let receiver = Arc::clone(&self);
        let actions = async move {
            receiver.receive_actions().await;
            // Nobody is there any more who looks at the traffic.
            receiver.client.ended().await
        };
        let accept = async {
            let mut failures = 0u32;
            loop {
                while connections.try_join_next().is_some() {}
                let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                    return Ok(());
                };
                match listener.accept().await {
                    Ok((stream, _)) => {
                        failures = 0;
                        let session = Arc::clone(&self);
                        let stop = stopped.clone();
                        connections.spawn(async move {
                            session.connection(stream, stop).await;
                            drop(permit);
                        });
                    }
                    Err(e) => {
                        failures += 1;
                        if failures >= 100 {
                            return Err(InspectError::Accept(e));
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        };
        let mut actions = std::pin::pin!(actions);
        let result = tokio::select! {
            result = accept => result,
            ended = actions.as_mut() => Err(ended.into()),
            () = shutdown => Ok(()),
        };
        let _ = stop.send(true);
        let drain = async { while connections.join_next().await.is_some() {} };
        // What outlasts the grace period is aborted when the set drops.
        let _ = timeout(self.limits.shutdown_grace, drain).await;
        result
    }
}
