// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An embedded session: one upstream, many clients, one unit at a time.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use provide_telemetry::get_logger;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};

use super::client::ClientQueue;
use super::pipeline::{each, within, Observers, Pipeline, Reader, Shared, Unit};
use super::{
    lock, ByteDirection, ClientFilter, ClientHandle, ClientMetadata, EmbedError, SessionLifecycle,
    SessionOptions, TelnetPolicy, UpstreamPipe, WireEventKind,
};

const LOGGER: &str = "uterm.embed";
const MAX_UPSTREAM_TIMEOUT: Duration = Duration::from_secs(3600);

tokio::task_local! {
    /// The sessions whose interceptor the task is inside of.
    static ACTIVE: Vec<usize>;
}

/// Bounds on what a session holds and how long it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionLimits {
    /// Clients attached at once.
    pub max_clients: usize,
    /// Units deferred at once.
    pub max_deferred: usize,
    /// The largest unit.
    pub max_payload_bytes: usize,
    /// How long the upstream may take to connect, to disconnect, or to take
    /// one unit; at most an hour.
    pub upstream_timeout: Duration,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            max_clients: 1024,
            max_deferred: 1024,
            max_payload_bytes: 1 << 20,
            upstream_timeout: Duration::from_secs(60),
        }
    }
}

impl SessionLimits {
    pub(super) fn validate(&self) -> Result<(), EmbedError> {
        let invalid = |name, reason: &str| EmbedError::InvalidOption {
            name,
            reason: reason.to_owned(),
        };
        for (name, value) in [
            ("max_clients", self.max_clients),
            ("max_deferred", self.max_deferred),
            ("max_payload_bytes", self.max_payload_bytes),
        ] {
            if value == 0 {
                return Err(invalid(name, "must be at least 1"));
            }
        }
        if self.upstream_timeout.is_zero() || self.upstream_timeout > MAX_UPSTREAM_TIMEOUT {
            return Err(invalid("upstream_timeout", "must be positive, at most 1h"));
        }
        Ok(())
    }

    pub(super) fn check_payload(&self, data: &[u8]) -> Result<(), EmbedError> {
        if data.len() <= self.max_payload_bytes {
            return Ok(());
        }
        Err(EmbedError::PayloadTooLarge {
            size: data.len(),
            limit: self.max_payload_bytes,
        })
    }
}

struct Inner {
    shared: Shared,
    telnet_policy: Arc<dyn TelnetPolicy>,
    services: HashMap<String, Arc<dyn Any + Send + Sync>>,
    lifecycle: Mutex<SessionLifecycle>,
    pipeline: AsyncMutex<Pipeline>,
}

/// An embedded session. Clones are the same session; when the last one is
/// gone, so is the task that reads the upstream.
///
/// Observers run where the unit is handled, one after the other, and must not
/// block.
#[derive(Clone)]
pub struct Session(Arc<Inner>);

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id())
            .field("lifecycle", &self.lifecycle())
            .finish_non_exhaustive()
    }
}

/// Puts the lifecycle back when a connection does not come about, also when
/// the caller gives up on it.
struct Rollback<'a> {
    inner: &'a Inner,
    original: Option<SessionLifecycle>,
}

impl Drop for Rollback<'_> {
    fn drop(&mut self) {
        if let Some(original) = self.original {
            self.inner.enter_phase(original, "");
        }
    }
}

impl Inner {
    fn enter_phase(&self, phase: SessionLifecycle, detail: &str) {
        *lock(&self.lifecycle) = phase;
        self.report_phase(phase, detail);
    }

    fn report_phase(&self, phase: SessionLifecycle, detail: &str) {
        for observer in each(&self.shared.observers.lifecycle) {
            observer(phase, detail);
        }
    }

    fn key(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    /// Waits for the units before this one.
    async fn pipeline(&self) -> Result<MutexGuard<'_, Pipeline>, EmbedError> {
        if ACTIVE.try_with(|ids| ids.contains(&self.key())) == Ok(true) {
            return Err(EmbedError::Reentrant);
        }
        Ok(self.pipeline.lock().await)
    }

    async fn open_pipeline(&self) -> Result<MutexGuard<'_, Pipeline>, EmbedError> {
        let pipeline = self.pipeline().await?;
        if pipeline.closed {
            return Err(EmbedError::Closed);
        }
        Ok(pipeline)
    }

    /// Runs `work`, which calls the interceptor, so that a call back into this
    /// session is noticed.
    async fn intercepting<T>(&self, work: impl Future<Output = T>) -> T {
        let mut active = ACTIVE.try_with(Clone::clone).unwrap_or_default();
        active.push(self.key());
        ACTIVE.scope(active, work).await
    }

    /// Closes a pipe the session is done with, whatever comes of it.
    async fn discard(&self, upstream: Option<Arc<dyn UpstreamPipe>>) {
        let Some(upstream) = upstream else { return };
        let timeout = self.shared.limits.upstream_timeout;
        if let Err(error) = within(timeout, "disconnect", upstream.disconnect()).await {
            get_logger(Some(LOGGER)).debug(&format!("embed_{error}"));
        }
    }
}

/// Reads one upstream until it ends or another takes its place.
async fn read_upstream(session: Weak<Inner>, upstream: Arc<dyn UpstreamPipe>, generation: u64) {
    loop {
        let received = upstream.receive().await;
        let Some(inner) = session.upgrade() else {
            return;
        };
        let mut pipeline = inner.pipeline.lock().await;
        if pipeline.generation != generation {
            return;
        }
        let data = match received {
            Ok(data) if !data.is_empty() => data,
            ended => {
                let detail = ended.err().map(|error| error.to_string());
                pipeline.reader = None;
                inner.enter_phase(
                    SessionLifecycle::UpstreamLost,
                    detail.as_deref().unwrap_or_default(),
                );
                return;
            }
        };
        let unit = Unit::new(ByteDirection::UpstreamToApp, &data);
        let work = pipeline.process(&inner.shared, unit);
        if let Err(error) = inner.intercepting(work).await {
            get_logger(Some(LOGGER)).warn(&format!("embed_unit_dropped: {error}"));
        }
    }
}

impl Session {
    pub(super) fn new(id: String, options: SessionOptions) -> Self {
        Self(Arc::new(Inner {
            shared: Shared {
                id,
                interceptor: options.interceptor,
                limits: options.limits,
                observers: Observers::default(),
            },
            telnet_policy: options.telnet_policy,
            services: options.services,
            lifecycle: Mutex::new(SessionLifecycle::Created),
            pipeline: AsyncMutex::default(),
        }))
    }

    /// The session's id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.0.shared.id
    }

    /// The phase the session is in.
    #[must_use]
    pub fn lifecycle(&self) -> SessionLifecycle {
        *lock(&self.0.lifecycle)
    }

    /// The telnet policy the session was created with.
    #[must_use]
    pub fn telnet_policy(&self) -> &Arc<dyn TelnetPolicy> {
        &self.0.telnet_policy
    }

    /// The service of that name, if it is a `T`.
    #[must_use]
    pub fn service<T: Any + Send + Sync>(&self, name: &str) -> Option<Arc<T>> {
        Arc::downcast(Arc::clone(self.0.services.get(name)?)).ok()
    }

    /// Calls back with every unit that reaches the clients.
    pub fn on_application_data(
        &self,
        observer: impl Fn(ByteDirection, &[u8]) + Send + Sync + 'static,
    ) {
        lock(&self.0.shared.observers.application).push(Arc::new(observer));
    }

    /// Calls back with every unit for the upstream, before the interceptor
    /// sees it, and with the client it came from.
    pub fn on_client_data(&self, observer: impl Fn(&[u8], Option<&str>) + Send + Sync + 'static) {
        lock(&self.0.shared.observers.client).push(Arc::new(observer));
    }

    /// Calls back with everything given to [`raise_wire`](Self::raise_wire).
    pub fn on_wire(&self, observer: impl Fn(WireEventKind, &[u8], &str) + Send + Sync + 'static) {
        lock(&self.0.shared.observers.wire).push(Arc::new(observer));
    }

    /// Calls back with every phase entered, and every client attached.
    pub fn on_lifecycle(&self, observer: impl Fn(SessionLifecycle, &str) + Send + Sync + 'static) {
        lock(&self.0.shared.observers.lifecycle).push(Arc::new(observer));
    }

    /// Tells the wire observers something.
    pub fn raise_wire(&self, kind: WireEventKind, data: &[u8], detail: &str) {
        for observer in each(&self.0.shared.observers.wire) {
            observer(kind, data, detail);
        }
    }

    /// Connects an upstream and starts reading it. When that fails the session
    /// is back in the phase it was in.
    ///
    /// # Errors
    /// [`EmbedError::AlreadyConnected`] while another is live, the upstream's
    /// own error or timeout, or [`EmbedError::Closed`].
    pub async fn connect_upstream(
        &self,
        upstream: Arc<dyn UpstreamPipe>,
    ) -> Result<(), EmbedError> {
        let mut pipeline = self.0.open_pipeline().await?;
        if pipeline.reader.is_some() {
            return Err(EmbedError::AlreadyConnected);
        }
        self.switch(&mut pipeline, upstream, &[]).await
    }

    /// Connects an upstream in place of the present one, if any, which goes on
    /// being used when that fails.
    ///
    /// # Errors
    /// The upstream's own error or timeout, or [`EmbedError::Closed`].
    pub async fn replace_upstream(
        &self,
        upstream: Arc<dyn UpstreamPipe>,
    ) -> Result<(), EmbedError> {
        let mut pipeline = self.0.open_pipeline().await?;
        self.switch(&mut pipeline, upstream, &[SessionLifecycle::Reconnecting])
            .await
    }

    async fn switch(
        &self,
        pipeline: &mut Pipeline,
        upstream: Arc<dyn UpstreamPipe>,
        phases: &[SessionLifecycle],
    ) -> Result<(), EmbedError> {
        let mut rollback = Rollback {
            inner: &self.0,
            original: Some(self.lifecycle()),
        };
        for phase in phases.iter().chain(&[SessionLifecycle::Connecting]) {
            self.0.enter_phase(*phase, "");
        }
        let timeout = self.0.shared.limits.upstream_timeout;
        within(timeout, "connect", upstream.connect()).await?;
        rollback.original = None;

        pipeline.generation = pipeline.generation.wrapping_add(1);
        let reader = read_upstream(
            Arc::downgrade(&self.0),
            Arc::clone(&upstream),
            pipeline.generation,
        );
        pipeline.reader = Some(Reader(tokio::spawn(reader)));
        let old = pipeline.upstream.replace(Arc::clone(&upstream));
        let old = old.filter(|old| !Arc::ptr_eq(old, &upstream));
        self.0.enter_phase(SessionLifecycle::Connected, "");
        self.0.discard(old).await;
        Ok(())
    }

    /// Records that the host is done negotiating with the upstream.
    ///
    /// # Errors
    /// [`EmbedError::Closed`].
    pub async fn mark_negotiated(&self) -> Result<(), EmbedError> {
        let pipeline = self.0.open_pipeline().await?;
        self.0.enter_phase(SessionLifecycle::Negotiated, "");
        if pipeline.upstream.as_ref().is_some_and(|p| p.is_connected()) {
            self.0.enter_phase(SessionLifecycle::Connected, "");
        }
        Ok(())
    }

    /// Attaches a client, which receives everything from here on.
    ///
    /// # Errors
    /// Invalid metadata, an id that is taken, too many clients, or
    /// [`EmbedError::Closed`].
    pub async fn attach_client(
        &self,
        metadata: ClientMetadata,
    ) -> Result<ClientHandle, EmbedError> {
        metadata.validate()?;
        let mut pipeline = self.0.open_pipeline().await?;
        pipeline.clients.retain(|_, client| client.is_open());
        if pipeline.clients.contains_key(&metadata.client_id) {
            return Err(EmbedError::ClientExists(metadata.client_id));
        }
        let limit = self.0.shared.limits.max_clients;
        if pipeline.clients.len() >= limit {
            return Err(EmbedError::LimitReached {
                what: "clients",
                limit,
            });
        }
        let id = metadata.client_id.clone();
        let queue = Arc::new(ClientQueue::new(metadata));
        pipeline.clients.insert(id.clone(), Arc::clone(&queue));
        self.0.report_phase(SessionLifecycle::ClientAttached, &id);
        Ok(ClientHandle { queue })
    }

    /// Detaches a client, if there is one of that id. What is queued for it
    /// can still be received.
    ///
    /// # Errors
    /// [`EmbedError::Reentrant`].
    pub async fn detach_client(&self, client_id: &str) -> Result<(), EmbedError> {
        if let Some(client) = self.0.pipeline().await?.clients.remove(client_id) {
            client.close();
        }
        Ok(())
    }

    /// Sends a unit to the upstream, through the interceptor.
    ///
    /// # Errors
    /// [`EmbedError::NotConnected`], the interceptor's or the upstream's error,
    /// a unit that is too large, or [`EmbedError::Closed`].
    pub async fn send_to_upstream(&self, data: &[u8]) -> Result<(), EmbedError> {
        self.send(data, None).await
    }

    /// Sends a unit to the upstream on behalf of a client, whose id the
    /// interceptor and the observers are given.
    ///
    /// # Errors
    /// As [`send_to_upstream`](Self::send_to_upstream).
    pub async fn send_from_client(&self, client_id: &str, data: &[u8]) -> Result<(), EmbedError> {
        self.send(data, Some(client_id)).await
    }

    async fn send(&self, data: &[u8], client_id: Option<&str>) -> Result<(), EmbedError> {
        let mut pipeline = self.0.open_pipeline().await?;
        let unit = Unit {
            client_id,
            ..Unit::new(ByteDirection::ClientToUpstream, data)
        };
        let work = pipeline.process(&self.0.shared, unit);
        self.0.intercepting(work).await
    }

    /// Sends a unit to the clients selected, past the interceptor. An empty
    /// one is not sent.
    ///
    /// # Errors
    /// A unit that is too large, or [`EmbedError::Closed`].
    pub async fn send_to_clients(
        &self,
        data: &[u8],
        filter: &ClientFilter,
    ) -> Result<(), EmbedError> {
        self.0.shared.limits.check_payload(data)?;
        let mut pipeline = self.0.open_pipeline().await?;
        pipeline.deliver(&self.0.shared, data, filter);
        Ok(())
    }

    /// Intercepts the units deferred so far once more, in order.
    ///
    /// # Errors
    /// As [`send_to_upstream`](Self::send_to_upstream); the unit that failed is
    /// dropped and those after it stay deferred.
    pub async fn flush_deferred(&self) -> Result<(), EmbedError> {
        let mut pipeline = self.0.open_pipeline().await?;
        let work = pipeline.flush(&self.0.shared);
        self.0.intercepting(work).await
    }

    /// Detaches every client and disconnects the upstream. Idempotent.
    ///
    /// # Errors
    /// [`EmbedError::Reentrant`].
    pub async fn close(&self) -> Result<(), EmbedError> {
        let mut pipeline = self.0.pipeline().await?;
        if pipeline.closed {
            return Ok(());
        }
        pipeline.closed = true;
        pipeline.reader = None;
        pipeline.forget_deferred();
        for client in std::mem::take(&mut pipeline.clients).into_values() {
            client.close();
        }
        self.0.enter_phase(SessionLifecycle::Shutdown, "");
        self.0.discard(pipeline.upstream.take()).await;
        Ok(())
    }
}
