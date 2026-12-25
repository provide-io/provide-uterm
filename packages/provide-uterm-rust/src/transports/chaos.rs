// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic fault injection for resilience tests (port of
//! `transports/chaos.go`).

use std::sync::Mutex;
use std::time::Duration;

use super::close::{CloseInitiator, TransportClose, TransportClosedError};
use super::net::lock;
use super::options::ConnectOptions;
use super::{ConnectionTransport, TransportFuture};

const DEFAULT_LABEL: &str = "chaos";

/// Which faults a [`ChaosTransport`] injects.
#[derive(Clone, Debug, Default)]
pub struct ChaosConfig {
    /// Seeds the jitter. Zero means 1.
    pub seed: u64,
    /// Injects a disconnect on every Nth receive (0 = never).
    pub disconnect_every_n_receives: u64,
    /// Turns every Nth receive into a timeout (0 = never).
    pub timeout_every_n_receives: u64,
    /// Delays every receive by a random time up to this.
    pub max_jitter: Duration,
    /// Prefixes the injected error messages. Empty means `chaos`.
    pub label: String,
}

/// Wraps a transport and injects faults into its receives.
pub struct ChaosTransport<T> {
    inner: T,
    config: ChaosConfig,
    state: Mutex<State>,
}

struct State {
    receives: u64,
    random: u64,
}

impl State {
    /// A uniform fraction in `0..=1`, from `SplitMix64`. Test tooling: this
    /// must repeat for a seed, not be unpredictable.
    fn fraction(&mut self) -> f64 {
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.random;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let high = u32::try_from((z ^ (z >> 31)) >> 32).unwrap_or(u32::MAX);
        f64::from(high) / f64::from(u32::MAX)
    }
}

/// Whether the `count`th receive is an `every`th one.
fn is_due(count: u64, every: u64) -> bool {
    count.checked_rem(every) == Some(0)
}

impl<T: ConnectionTransport> ChaosTransport<T> {
    /// Wraps `inner`.
    pub fn new(inner: T, config: ChaosConfig) -> Self {
        let random = config.seed.max(1);
        Self {
            inner,
            config,
            state: Mutex::new(State {
                receives: 0,
                random,
            }),
        }
    }

    /// The wrapped transport.
    pub fn inner(&self) -> &T {
        &self.inner
    }

    fn label(&self) -> &str {
        if self.config.label.is_empty() {
            DEFAULT_LABEL
        } else {
            &self.config.label
        }
    }
}

impl<T: ConnectionTransport> ConnectionTransport for ChaosTransport<T> {
    fn connect<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        options: &'a ConnectOptions,
    ) -> TransportFuture<'a, ()> {
        self.inner.connect(host, port, options)
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        self.inner.disconnect()
    }

    fn send<'a>(&'a self, data: &'a [u8]) -> TransportFuture<'a, ()> {
        self.inner.send(data)
    }

    fn receive(&self, max_bytes: usize, timeout: Duration) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async move {
            let (count, jitter) = {
                let mut state = lock(&self.state);
                state.receives = state.receives.wrapping_add(1);
                let jitter = if self.config.max_jitter.is_zero() {
                    Duration::ZERO
                } else {
                    let seconds = self.config.max_jitter.as_secs_f64() * state.fraction();
                    Duration::try_from_secs_f64(seconds).unwrap_or(self.config.max_jitter)
                };
                (state.receives, jitter)
            };
            if !jitter.is_zero() {
                tokio::time::sleep(jitter).await;
            }
            if is_due(count, self.config.disconnect_every_n_receives) {
                // The injected fault is what is reported, not a failing close.
                let _ = self.inner.disconnect().await;
                let message = format!("{}: injected disconnect on receive #{count}", self.label());
                let close =
                    TransportClose::new(CloseInitiator::Unknown).with_reason("injected disconnect");
                return Err(TransportClosedError::new(message, close).into());
            }
            if is_due(count, self.config.timeout_every_n_receives) {
                tokio::time::sleep(timeout).await;
                return Ok(Vec::new());
            }
            self.inner.receive(max_bytes, timeout).await
        })
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }
}
