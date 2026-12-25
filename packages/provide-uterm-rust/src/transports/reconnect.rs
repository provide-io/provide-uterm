// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Automatic reconnection with bounded exponential backoff (port of
//! `transports/reconnect.go`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use provide_telemetry::get_logger;
use tokio::sync::Mutex as AsyncMutex;

use crate::defaults::{RECONNECT_BASE_BACKOFF_S, RECONNECT_MAX_BACKOFF_S, RECONNECT_MAX_RETRIES};

use super::close::TransportClose;
use super::error::{RetryPhase, TransportError};
use super::net::lock;
use super::options::ConnectOptions;
use super::{ConnectionTransport, TransportFuture};

/// Largest accepted retry budget.
pub const MAX_RETRIES_LIMIT: u32 = 10_000;
/// Largest accepted backoff.
const MAX_BACKOFF_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);
const LOGGER: &str = "uterm.transports.reconnect";

/// Retry budget and backoff for reconnect attempts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconnectPolicy {
    /// Attempts before giving up.
    pub max_retries: u32,
    /// First delay; each further one doubles.
    pub base_backoff: Duration,
    /// Ceiling for the delay.
    pub max_backoff: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            max_retries: RECONNECT_MAX_RETRIES,
            base_backoff: Duration::from_secs_f64(RECONNECT_BASE_BACKOFF_S),
            max_backoff: Duration::from_secs_f64(RECONNECT_MAX_BACKOFF_S),
        }
    }
}

impl ReconnectPolicy {
    /// The delay before a one-based attempt. Saturates at the ceiling, however
    /// large the attempt number.
    #[must_use]
    pub fn delay(&self, attempt: u32) -> Duration {
        let factor = 1u32
            .checked_shl(attempt.saturating_sub(1))
            .unwrap_or(u32::MAX);
        self.base_backoff
            .saturating_mul(factor)
            .min(self.max_backoff)
    }

    fn validate(&self) -> Result<(), TransportError> {
        if self.max_retries > MAX_RETRIES_LIMIT {
            return Err(TransportError::invalid(
                "max_retries",
                format!("must be at most {MAX_RETRIES_LIMIT}"),
            ));
        }
        if self.base_backoff > MAX_BACKOFF_LIMIT || self.max_backoff > MAX_BACKOFF_LIMIT {
            return Err(TransportError::invalid(
                "backoff",
                format!("must be at most {MAX_BACKOFF_LIMIT:?}"),
            ));
        }
        Ok(())
    }
}

/// Creates a fresh, unconnected transport.
pub type TransportFactory = Box<dyn Fn() -> Arc<dyn ConnectionTransport> + Send + Sync>;
/// Waits out a backoff delay.
pub type SleepFn = Box<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;
/// Whether a failure should trigger a reconnect.
pub type RetryableFn = Box<dyn Fn(&TransportError) -> bool + Send + Sync>;
/// Called with the new transport after a successful reconnect.
pub type ReconnectHook = Box<dyn Fn(&Arc<dyn ConnectionTransport>) + Send + Sync>;

/// Configures a [`ReconnectingTransport`]. Every `None` means the default.
#[derive(Default)]
pub struct ReconnectingOptions {
    /// Retry budget and backoff.
    pub policy: ReconnectPolicy,
    /// Replaces the real timer.
    pub sleep: Option<SleepFn>,
    /// Replaces [`TransportError::is_retryable`].
    pub is_retryable: Option<RetryableFn>,
    /// Called after each successful reconnect.
    pub on_reconnect: Option<ReconnectHook>,
}

struct Target {
    host: String,
    port: u16,
    options: ConnectOptions,
}

#[derive(Default)]
struct State {
    inner: Option<Arc<dyn ConnectionTransport>>,
    target: Option<Arc<Target>>,
    /// Counts `connect` and `disconnect` calls, so a reconnect that they
    /// overtook does not bring a connection back from the dead.
    epoch: u64,
    last_close: Option<TransportClose>,
}

/// Wraps a transport factory and reconnects when the connection drops.
pub struct ReconnectingTransport {
    factory: TransportFactory,
    policy: ReconnectPolicy,
    sleep: SleepFn,
    is_retryable: RetryableFn,
    on_reconnect: Option<ReconnectHook>,
    state: Mutex<State>,
    /// Held while reconnecting: a send and a receive that both see the drop
    /// share one new connection instead of opening one each.
    reconnecting: AsyncMutex<()>,
}

impl ReconnectingTransport {
    /// Wraps `factory`.
    ///
    /// # Errors
    /// A policy with an out-of-range budget or backoff.
    pub fn new(
        factory: TransportFactory,
        options: ReconnectingOptions,
    ) -> Result<Self, TransportError> {
        options.policy.validate()?;
        Ok(Self {
            factory,
            policy: options.policy,
            sleep: options
                .sleep
                .unwrap_or_else(|| Box::new(|delay| Box::pin(tokio::time::sleep(delay)))),
            is_retryable: options
                .is_retryable
                .unwrap_or_else(|| Box::new(TransportError::is_retryable)),
            on_reconnect: options.on_reconnect,
            state: Mutex::default(),
            reconnecting: AsyncMutex::new(()),
        })
    }

    /// The transport currently in use.
    #[must_use]
    pub fn inner(&self) -> Option<Arc<dyn ConnectionTransport>> {
        lock(&self.state).inner.clone()
    }

    /// How the connection behind the most recent reconnect, or behind the
    /// final failure, ended; `None` if no retried failure reported a close.
    #[must_use]
    pub fn last_close(&self) -> Option<TransportClose> {
        lock(&self.state).last_close.clone()
    }

    fn is_current(&self, epoch: u64) -> bool {
        lock(&self.state).epoch == epoch
    }

    /// Connects through the factory, retrying within the budget. Failures
    /// that would only repeat end it at once.
    async fn connect_with_retries(
        &self,
        target: &Target,
        epoch: u64,
        phase: RetryPhase,
    ) -> Result<Arc<dyn ConnectionTransport>, TransportError> {
        let mut retries = 0;
        loop {
            if !self.is_current(epoch) {
                return Err(TransportError::NotConnected);
            }
            let inner = (self.factory)();
            let failure = match inner
                .connect(&target.host, target.port, &target.options)
                .await
            {
                Ok(()) => return self.install(inner, epoch).await,
                Err(failure) => failure,
            };
            if failure.is_permanent() {
                return Err(failure);
            }
            if retries >= self.policy.max_retries {
                return Err(TransportError::RetriesExhausted {
                    phase,
                    source: Box::new(failure),
                });
            }
            retries += 1;
            get_logger(Some(LOGGER)).debug(&format!("reconnect attempt {retries}: {failure}"));
            (self.sleep)(self.policy.delay(retries)).await;
        }
    }

    /// Makes `inner` the transport in use, unless it was overtaken.
    async fn install(
        &self,
        inner: Arc<dyn ConnectionTransport>,
        epoch: u64,
    ) -> Result<Arc<dyn ConnectionTransport>, TransportError> {
        let current = {
            let mut state = lock(&self.state);
            let current = state.epoch == epoch;
            if current {
                state.inner = Some(Arc::clone(&inner));
            }
            current
        };
        if current {
            Ok(inner)
        } else {
            inner.disconnect().await?;
            Err(TransportError::NotConnected)
        }
    }

    /// Replaces `dead`, unless another caller already has.
    async fn reconnect(
        &self,
        dead: &Arc<dyn ConnectionTransport>,
        attempt: u32,
    ) -> Result<(), TransportError> {
        let _guard = self.reconnecting.lock().await;
        let (target, epoch) = {
            let state = lock(&self.state);
            match (&state.inner, &state.target) {
                (Some(inner), _) if !Arc::ptr_eq(inner, dead) => return Ok(()),
                (Some(_), Some(target)) => (Arc::clone(target), state.epoch),
                _ => return Err(TransportError::NotConnected),
            }
        };
        // Best effort: it is being replaced because it is broken.
        let _ = dead.disconnect().await;
        let delay = self.policy.delay(attempt);
        if !delay.is_zero() {
            (self.sleep)(delay).await;
        }
        let inner = self
            .connect_with_retries(&target, epoch, RetryPhase::Reconnect)
            .await?;
        if let Some(hook) = &self.on_reconnect {
            hook(&inner);
        }
        Ok(())
    }

    async fn run<'a, T>(
        &'a self,
        operation: impl Fn(Arc<dyn ConnectionTransport>) -> TransportFuture<'a, T> + Send + Sync,
    ) -> Result<T, TransportError> {
        let mut retries = 0;
        loop {
            let inner = self.inner().ok_or(TransportError::NotConnected)?;
            let failure = match operation(Arc::clone(&inner)).await {
                Ok(value) => return Ok(value),
                Err(failure) => failure,
            };
            if !(self.is_retryable)(&failure) {
                return Err(failure);
            }
            if let TransportError::Closed(closed) = &failure {
                lock(&self.state).last_close = Some(closed.close.clone());
            }
            if retries >= self.policy.max_retries {
                // The retries are what failed, not the farewell.
                let _ = inner.disconnect().await;
                return Err(TransportError::RetriesExhausted {
                    phase: RetryPhase::Reconnect,
                    source: Box::new(failure),
                });
            }
            retries += 1;
            self.reconnect(&inner, retries).await?;
        }
    }
}

impl ConnectionTransport for ReconnectingTransport {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            self.disconnect().await?;
            let target = Arc::new(Target {
                host: host.to_owned(),
                port,
                options: options.clone(),
            });
            let epoch = {
                let mut state = lock(&self.state);
                state.target = Some(Arc::clone(&target));
                state.epoch = state.epoch.wrapping_add(1);
                state.epoch
            };
            self.connect_with_retries(&target, epoch, RetryPhase::Connect)
                .await
                .map(|_| ())
        })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            let inner = {
                let mut state = lock(&self.state);
                state.epoch = state.epoch.wrapping_add(1);
                state.inner.take()
            };
            match inner {
                Some(inner) => inner.disconnect().await,
                None => Ok(()),
            }
        })
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(self.run(move |inner| Box::pin(async move { inner.send(data).await })))
    }

    /// A timeout is not a drop: it returns no bytes and does not reconnect.
    fn receive(&self, max_bytes: usize, timeout: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(
            self.run(move |inner| Box::pin(async move { inner.receive(max_bytes, timeout).await })),
        )
    }

    fn is_connected(&self) -> bool {
        self.inner().is_some_and(|inner| inner.is_connected())
    }
}
