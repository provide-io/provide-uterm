// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A recording store behind a webhook (Go `recording_webhook.go`, Python
//! `server/recording.py`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc as reply, Arc};
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;
use url::Url;

use crate::hub::MetricFn;
use crate::pycompat::{dumps, DumpsOptions};
use crate::recording::{Event, Meta, Query, Result, Store};
use crate::serverauth::{
    bearer_headers, names_a_host, Egress, HttpClient, WebhookError, EGRESS_RESOLVE_TIMEOUT_S,
};
use crate::serverconfig::{RecordingConfig, Secret};

/// Writes that may wait for the endpoint, and their bytes.
const MAX_QUEUED_WRITES: usize = 1024;
const MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;
/// Reads that may wait at once.
const MAX_QUEUED_READS: usize = 64;
/// The largest answer read, in bytes.
const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
/// The longest a request may take, whatever is configured.
const MAX_TIMEOUT_S: f64 = 60.0;

/// Counts the writes the endpoint did not take: refused, failed or dropped.
const LOST_METRIC: &str = "recording_webhook_writes_lost_total";

/// A write: the JSON to post.
struct Write(String);

/// A read, and who waits for the answer.
struct Read {
    url: Url,
    reply: reply::SyncSender<Option<Value>>,
}

/// A [`Store`] that hands everything to an HTTP endpoint and keeps nothing.
///
/// Writes are posted in order by a thread of its own, so recording never waits
/// for the endpoint; reads block the caller. All of it is best effort, as in
/// the reference: a refused address, a failure, an answer that is not a
/// success or a full queue loses the write, which is logged and counted, and a
/// failed read is an empty recording. The secret is a bearer token.
pub struct WebhookRecordingStore {
    base: String,
    timeout: Duration,
    writes: mpsc::Sender<Write>,
    reads: mpsc::Sender<Read>,
    queued_bytes: Arc<AtomicUsize>,
    on_metric: Option<MetricFn>,
}

impl std::fmt::Debug for WebhookRecordingStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookRecordingStore")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// Notes a write that is lost.
fn lost(on_metric: Option<&MetricFn>, message: &str) {
    if let Some(on_metric) = on_metric {
        on_metric(LOST_METRIC, 1);
    }
    warn(message);
}

fn warn(message: &str) {
    provide_telemetry::get_logger(Some("uterm.server.recording")).warn(message);
}

/// The requests of a store. Internal hosts are fine, as the operator chose this
/// one; metadata services are not.
struct Endpoint {
    url: String,
    secret: Option<Secret>,
    http: HttpClient,
}

impl Endpoint {
    async fn post(&self, body: String) -> std::result::Result<(), WebhookError> {
        let headers = bearer_headers(self.secret.as_ref())?;
        let body = body.into_bytes();
        // An error is not what the endpoint says about it, which may quote the
        // recording.
        self.http.post(&self.url, headers, body).await.map(drop)
    }

    async fn get(&self, url: &Url) -> std::result::Result<Option<Value>, WebhookError> {
        let headers = bearer_headers(self.secret.as_ref())?;
        let answer = self.http.get(url.as_str(), headers).await?;
        Ok(serde_json::from_slice(&answer.body).ok())
    }
}

impl WebhookRecordingStore {
    /// A store for the endpoint at `url`, which `egress` is the way to. An empty
    /// secret is none. Writes that are lost are reported to `on_metric`.
    ///
    /// # Errors
    ///
    /// The thread that talks to the endpoint could not be started.
    pub fn new(
        url: &str,
        secret: Option<Secret>,
        timeout_s: f64,
        egress: Egress,
        on_metric: Option<MetricFn>,
    ) -> std::io::Result<Self> {
        let timeout =
            Duration::try_from_secs_f64(timeout_s.min(MAX_TIMEOUT_S)).unwrap_or(Duration::ZERO);
        let endpoint = Arc::new(Endpoint {
            url: url.to_owned(),
            secret,
            http: HttpClient::new(timeout, egress).reading(MAX_REPLY_BYTES),
        });
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let (writes, writing) = mpsc::channel(MAX_QUEUED_WRITES);
        let (reads, reading) = mpsc::channel(MAX_QUEUED_READS);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let queued = Arc::clone(&queued_bytes);
        let report = on_metric.clone();
        std::thread::Builder::new()
            .name("uterm-recording-webhook".to_owned())
            .spawn(move || {
                runtime.block_on(async {
                    let reader = tokio::spawn(serve_reads(Arc::clone(&endpoint), reading));
                    serve_writes(&endpoint, writing, &queued, report.as_ref()).await;
                    let _ = reader.await;
                });
            })?;
        Ok(Self {
            base: url.to_owned(),
            timeout,
            writes,
            reads,
            queued_bytes,
            on_metric,
        })
    }

    /// The store a configuration names; `None` without a `webhook_url`.
    ///
    /// # Errors
    ///
    /// As [`WebhookRecordingStore::new`].
    pub fn from_config(
        config: &RecordingConfig,
        egress: Egress,
        on_metric: Option<MetricFn>,
    ) -> std::io::Result<Option<Self>> {
        let Some(url) = config.webhook_url.as_deref() else {
            return Ok(None);
        };
        Self::new(
            url,
            config.webhook_secret.clone(),
            config.webhook_timeout_s,
            egress,
            on_metric,
        )
        .map(Some)
    }

    fn write(&self, session_id: &str, action: &str, payload: Option<(&str, Value)>) {
        let mut data = Map::new();
        data.insert("session_id".to_owned(), session_id.into());
        data.insert("action".to_owned(), action.into());
        data.extend(payload.map(|(name, value)| (name.to_owned(), value)));
        let body = dumps(&data.into(), &DumpsOptions::WIRE);
        let size = body.len();
        let queued = self.queued_bytes.fetch_add(size, Ordering::SeqCst);
        if queued + size > MAX_QUEUED_BYTES || self.writes.try_send(Write(body)).is_err() {
            self.queued_bytes.fetch_sub(size, Ordering::SeqCst);
            let message = format!("recording_webhook_write_dropped action={action}");
            lost(self.on_metric.as_ref(), &message);
        }
    }

    fn read(&self, session_id: &str, what: &str, query: &[(&str, String)]) -> Option<Value> {
        let id = utf8_percent_encode(session_id, NON_ALPHANUMERIC);
        // The parser would take what follows a missing host for one.
        let base = names_a_host(&self.base).then_some(&self.base)?;
        let mut url = Url::parse(&format!("{base}/{id}/{what}")).ok()?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let (reply, answer) = reply::sync_channel(1);
        self.reads.try_send(Read { url, reply }).ok()?;
        // As long as resolving and asking may take, and some more.
        let limit = Duration::from_secs(EGRESS_RESOLVE_TIMEOUT_S);
        let limit = limit.saturating_add(self.timeout.saturating_mul(2));
        answer.recv_timeout(limit).ok()?
    }
}

async fn serve_writes(
    endpoint: &Endpoint,
    mut writes: mpsc::Receiver<Write>,
    queued_bytes: &AtomicUsize,
    on_metric: Option<&MetricFn>,
) {
    while let Some(Write(body)) = writes.recv().await {
        let size = body.len();
        if let Err(error) = endpoint.post(body).await {
            let message = format!("recording_webhook_write_failed error={error}");
            lost(on_metric, &message);
        }
        queued_bytes.fetch_sub(size, Ordering::SeqCst);
    }
}

async fn serve_reads(endpoint: Arc<Endpoint>, mut reads: mpsc::Receiver<Read>) {
    while let Some(Read { url, reply }) = reads.recv().await {
        let endpoint = Arc::clone(&endpoint);
        tokio::spawn(async move {
            let answer = endpoint.get(&url).await.unwrap_or_else(|error| {
                warn(&format!("recording_webhook_read_failed error={error}"));
                None
            });
            // The caller may have given up.
            let _ = reply.try_send(answer);
        });
    }
}

impl Store for WebhookRecordingStore {
    fn start_session(&self, session_id: &str, metadata: &Map<String, Value>) -> Result<()> {
        let metadata = Value::Object(metadata.clone());
        self.write(session_id, "start", Some(("metadata", metadata)));
        Ok(())
    }

    fn append_events(&self, session_id: &str, events: &[Event]) -> Result<()> {
        self.write(session_id, "append", Some(("events", json!(events))));
        Ok(())
    }

    fn end_session(&self, session_id: &str) -> Result<()> {
        self.write(session_id, "end", None);
        Ok(())
    }

    fn retire_session(&self, session_id: &str) -> Result<()> {
        self.write(session_id, "retire", None);
        Ok(())
    }

    fn recording_meta(&self, session_id: &str) -> Result<Meta> {
        let answer = self.read(session_id, "meta", &[]).unwrap_or_default();
        Ok(Meta {
            session_id: session_id.to_owned(),
            exists: answer.get("exists").and_then(Value::as_bool) == Some(true),
            size_bytes: answer
                .get("size_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            ..Meta::default()
        })
    }

    fn get_entries(&self, session_id: &str, query: &Query) -> Result<Vec<Event>> {
        let limit = crate::recording::normalize_limit(query.limit);
        let mut params = vec![("limit", limit.to_string())];
        params.extend(query.offset.map(|offset| ("offset", offset.to_string())));
        let event = query.event.as_ref().filter(|event| !event.is_empty());
        params.extend(event.map(|event| ("event", event.clone())));
        let answer = self.read(session_id, "entries", &params);
        let entries = match answer {
            Some(Value::Object(mut answer)) => answer.shift_remove("entries"),
            _ => None,
        };
        let Some(Value::Array(entries)) = entries else {
            return Ok(Vec::new());
        };
        let entries = entries.into_iter().filter_map(|entry| match entry {
            Value::Object(entry) => Some(entry),
            _ => None,
        });
        Ok(entries.take(limit).collect())
    }
}
