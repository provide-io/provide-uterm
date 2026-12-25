// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The way of a unit through a session: interceptor, then upstream or clients.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::task::JoinHandle;

use super::client::ClientQueue;
use super::{
    lock, BoxError, ByteDirection, ClientFilter, EmbedError, InterceptResult, SessionLifecycle,
    SessionLimits, UpstreamPipe, WireEventKind,
};

/// How deeply injections and sends from inside an interceptor may nest.
pub const MAX_PIPELINE_DEPTH: usize = 16;

/// Sees every unit of a session and decides what becomes of it.
#[async_trait]
pub trait ByteInterceptor: Send + Sync {
    /// A unit from the upstream.
    ///
    /// # Errors
    /// Any; the unit is dropped and the session goes on.
    async fn on_upstream(
        &self,
        context: &mut InterceptContext<'_>,
    ) -> Result<InterceptResult, BoxError>;

    /// A unit for the upstream.
    ///
    /// # Errors
    /// Any; the unit is dropped and its sender is told.
    async fn on_client(
        &self,
        context: &mut InterceptContext<'_>,
    ) -> Result<InterceptResult, BoxError>;
}

/// Lets every unit through.
#[derive(Debug, Clone, Copy, Default)]
pub struct PassThrough;

#[async_trait]
impl ByteInterceptor for PassThrough {
    async fn on_upstream(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Ok(InterceptResult::Pass)
    }

    async fn on_client(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Ok(InterceptResult::Pass)
    }
}

type AppObserver = Arc<dyn Fn(ByteDirection, &[u8]) + Send + Sync>;
type ClientObserver = Arc<dyn Fn(&[u8], Option<&str>) + Send + Sync>;
type WireObserver = Arc<dyn Fn(WireEventKind, &[u8], &str) + Send + Sync>;
type LifecycleObserver = Arc<dyn Fn(SessionLifecycle, &str) + Send + Sync>;

/// Everyone who asked to be told.
#[derive(Default)]
pub(super) struct Observers {
    pub(super) application: Mutex<Vec<AppObserver>>,
    pub(super) client: Mutex<Vec<ClientObserver>>,
    pub(super) wire: Mutex<Vec<WireObserver>>,
    pub(super) lifecycle: Mutex<Vec<LifecycleObserver>>,
}

/// The observers of one kind, copied so that they may register others.
pub(super) fn each<T: ?Sized>(observers: &Mutex<Vec<Arc<T>>>) -> Vec<Arc<T>> {
    lock(observers).clone()
}

/// The parts of a session that never change.
pub(super) struct Shared {
    pub(super) id: String,
    pub(super) interceptor: Arc<dyn ByteInterceptor>,
    pub(super) limits: SessionLimits,
    pub(super) observers: Observers,
}

/// The task that reads the upstream; stopped when dropped.
#[derive(Debug)]
pub(super) struct Reader(pub(super) JoinHandle<()>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug)]
struct Deferred {
    direction: ByteDirection,
    data: Vec<u8>,
    client_id: Option<String>,
}

/// The parts of a session that one unit at a time works on.
#[derive(Default)]
pub(super) struct Pipeline {
    pub(super) upstream: Option<Arc<dyn UpstreamPipe>>,
    pub(super) reader: Option<Reader>,
    /// Counts upstreams, so that a reader knows whether it is still the one.
    pub(super) generation: u64,
    pub(super) clients: BTreeMap<String, Arc<ClientQueue>>,
    pub(super) closed: bool,
    deferred: VecDeque<Deferred>,
}

/// A unit about to be intercepted.
#[derive(Clone, Copy)]
pub(super) struct Unit<'a> {
    pub(super) direction: ByteDirection,
    pub(super) data: &'a [u8],
    pub(super) client_id: Option<&'a str>,
    pub(super) from_deferred: bool,
    pub(super) depth: usize,
}

impl<'a> Unit<'a> {
    pub(super) fn new(direction: ByteDirection, data: &'a [u8]) -> Self {
        Self {
            direction,
            data,
            client_id: None,
            from_deferred: false,
            depth: 0,
        }
    }
}

/// A unit under interception.
pub struct InterceptContext<'a> {
    /// The session's id.
    pub session_id: &'a str,
    /// Which way the unit travels.
    pub direction: ByteDirection,
    /// The unit.
    pub data: &'a [u8],
    /// The client it came from, if one is known.
    pub client_id: Option<&'a str>,
    shared: &'a Shared,
    pipeline: &'a mut Pipeline,
    depth: usize,
}

impl InterceptContext<'_> {
    /// Sends to the upstream before this unit is done, through
    /// [`ByteInterceptor::on_client`]. The session's own method waits until it
    /// is done, and so must not be used here.
    ///
    /// # Errors
    /// As [`Session::send_to_upstream`](super::Session::send_to_upstream), and
    /// [`EmbedError::TooDeep`].
    pub async fn send_to_upstream(&mut self, data: &[u8]) -> Result<(), EmbedError> {
        let unit = Unit {
            depth: self.depth + 1,
            ..Unit::new(ByteDirection::ClientToUpstream, data)
        };
        self.pipeline.process(self.shared, unit).await
    }
}

/// Runs an upstream operation under the session's deadline.
pub(super) async fn within<T>(
    timeout: Duration,
    operation: &'static str,
    work: impl Future<Output = Result<T, BoxError>>,
) -> Result<T, EmbedError> {
    match tokio::time::timeout(timeout, work).await {
        Ok(result) => result.map_err(|source| EmbedError::Upstream { operation, source }),
        Err(_) => Err(EmbedError::UpstreamTimeout { operation, timeout }),
    }
}

impl Pipeline {
    /// Intercepts one unit and does what the interceptor says.
    pub(super) async fn process(
        &mut self,
        shared: &Shared,
        unit: Unit<'_>,
    ) -> Result<(), EmbedError> {
        let Unit {
            direction,
            client_id,
            mut from_deferred,
            mut depth,
            ..
        } = unit;
        let mut data = Cow::Borrowed(unit.data);
        loop {
            if depth >= MAX_PIPELINE_DEPTH {
                return Err(EmbedError::TooDeep {
                    limit: MAX_PIPELINE_DEPTH,
                });
            }
            shared.limits.check_payload(&data)?;
            let mut context = InterceptContext {
                session_id: &shared.id,
                direction,
                data: &data,
                client_id,
                shared,
                pipeline: self,
                depth,
            };
            let result = match direction {
                ByteDirection::UpstreamToApp => shared.interceptor.on_upstream(&mut context).await,
                ByteDirection::ClientToUpstream => {
                    for observer in each(&shared.observers.client) {
                        observer(&data, client_id);
                    }
                    shared.interceptor.on_client(&mut context).await
                }
            };
            match result.map_err(EmbedError::Interceptor)? {
                InterceptResult::Pass => return self.forward(shared, direction, &data).await,
                InterceptResult::Replace(other) => {
                    shared.limits.check_payload(&other)?;
                    return self.forward(shared, direction, &other).await;
                }
                InterceptResult::Consume => return Ok(()),
                InterceptResult::Defer if from_deferred => return Ok(()),
                InterceptResult::Defer => {
                    return self.defer(
                        shared.limits.max_deferred,
                        Deferred {
                            direction,
                            data: data.into_owned(),
                            client_id: client_id.map(str::to_owned),
                        },
                    );
                }
                InterceptResult::Inject(other) => {
                    data = Cow::Owned(other);
                    from_deferred = false;
                    depth += 1;
                }
            }
        }
    }

    fn defer(&mut self, limit: usize, unit: Deferred) -> Result<(), EmbedError> {
        if self.deferred.len() >= limit {
            return Err(EmbedError::LimitReached {
                what: "deferred units",
                limit,
            });
        }
        self.deferred.push_back(unit);
        Ok(())
    }

    /// Processes what is deferred now, though not what that defers in turn.
    pub(super) async fn flush(&mut self, shared: &Shared) -> Result<(), EmbedError> {
        for _ in 0..self.deferred.len() {
            let Some(deferred) = self.deferred.pop_front() else {
                break;
            };
            let unit = Unit {
                client_id: deferred.client_id.as_deref(),
                from_deferred: true,
                ..Unit::new(deferred.direction, &deferred.data)
            };
            self.process(shared, unit).await?;
        }
        Ok(())
    }

    async fn forward(
        &mut self,
        shared: &Shared,
        direction: ByteDirection,
        data: &[u8],
    ) -> Result<(), EmbedError> {
        if data.is_empty() {
            return Ok(());
        }
        if direction == ByteDirection::UpstreamToApp {
            self.deliver(shared, data, &ClientFilter::default());
            return Ok(());
        }
        let upstream = self.upstream.as_ref().filter(|pipe| pipe.is_connected());
        let upstream = upstream.ok_or(EmbedError::NotConnected)?;
        within(shared.limits.upstream_timeout, "send", upstream.send(data)).await
    }

    /// Queues a unit for the clients selected, and shows it to the host.
    pub(super) fn deliver(&mut self, shared: &Shared, data: &[u8], filter: &ClientFilter) {
        if data.is_empty() {
            return;
        }
        let unit = Arc::from(data);
        self.clients.retain(|_, client| {
            if filter.matches(&client.metadata) {
                client.push(&unit)
            } else {
                client.is_open()
            }
        });
        for observer in each(&shared.observers.application) {
            observer(ByteDirection::UpstreamToApp, data);
        }
    }

    pub(super) fn forget_deferred(&mut self) {
        self.deferred.clear();
    }
}
