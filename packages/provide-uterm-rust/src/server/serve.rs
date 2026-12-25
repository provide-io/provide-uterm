// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Accepting connections, and stopping.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use super::auth::Peer;
use super::connection::Watched;
use super::middleware::Site;
use super::routes::{self, BackgroundLoop};
use super::state::{AppState, RoutesFn};
use super::testmode;

/// Most connections served at once, WebSocket ones included; further ones wait in
/// the backlog.
pub const MAX_CONNECTIONS: u32 = 16_384;
/// How long a client has to send its request headers, and how long a kept
/// connection may idle between requests.
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest request head accepted, in bytes.
pub const MAX_HEAD_BYTES: usize = 64 * 1024;
/// How long requests and WebSocket connections have to finish at shutdown.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the last telemetry has to reach its webhook at shutdown.
pub const TELEMETRY_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the server waits for [`ServerBuilder::on_started`](super::ServerBuilder::on_started)
/// before it accepts connections regardless.
pub const ON_STARTED_TIMEOUT: Duration = Duration::from_secs(10);
/// Pause after a failed accept, which usually means too many open files.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// A connection's place among the [`MAX_CONNECTIONS`]. A WebSocket outlives the
/// connection it began on, so it takes the place along.
#[derive(Clone)]
pub(super) struct Slot(#[allow(dead_code, reason = "held for its Drop")] Arc<OwnedSemaphorePermit>);

/// The assembled server. [`ServerBuilder`](super::ServerBuilder) makes it.
#[derive(Clone)]
pub struct Server {
    state: AppState,
    site: Arc<Site>,
    loops: Vec<BackgroundLoop>,
    paths: Vec<String>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").finish_non_exhaustive()
    }
}

impl Server {
    pub(super) fn new(state: AppState, extra: &[RoutesFn]) -> Self {
        let mut group = routes::all(&state);
        for routes in extra {
            group = group.merge(routes(&state));
        }
        let paths = group.paths().to_vec();
        let (router, loops) = group.finish();
        Self {
            site: Site::new(state.clone(), router),
            state,
            loops,
            paths,
        }
    }

    /// What the handlers share.
    #[must_use]
    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// The path of every route the server has, in axum's syntax
    /// (`/api/sessions/{session_id}`), those for sockets included.
    #[must_use]
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    /// The whole server as a router, to call without a socket or to mount in
    /// another one. It starts no loops and is not ready until
    /// [`ServerState::mark_ready`](super::ServerState::mark_ready).
    pub fn handler(&self) -> Router {
        let site = Arc::clone(&self.site);
        Router::new().fallback(move |request: Request| Arc::clone(&site).handle(request))
    }

    /// Serves `listener` until `stop` ends, then shuts down in order: no new
    /// connections, not ready any more, [`DRAIN_TIMEOUT`] for the open ones,
    /// the loops, the hub, the telemetry still to be delivered, the audit
    /// chain's head.
    ///
    /// Binding is the caller's job, so a test can take an ephemeral port and
    /// read it off the listener.
    pub async fn serve(self, listener: TcpListener, stop: impl Future<Output = ()>) {
        if self.state.test_mode {
            super::log_warn(testmode::WARNING);
        }
        for line in super::unused::unused_settings(&self.state.config) {
            super::log_warn(&line);
        }
        super::audit::resume(&self.state).await;
        let mut loops = JoinSet::new();
        for run in &self.loops {
            loops.spawn(run(self.state.clone(), self.state.stop_signal()));
        }
        let mut boot = JoinSet::new();
        tokio::pin!(stop);
        self.state.mark_ready();
        let stopped = tokio::select! {
            biased;
            () = &mut stop => true,
            () = run_on_started(&self.state, ON_STARTED_TIMEOUT, &mut boot) => false,
        };

        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS as usize));
        if !stopped {
            if let Ok(address) = listener.local_addr() {
                super::log_info(&format!("uterm_server_listening address={address}"));
            }
            self.accept(&listener, &slots, stop).await;
        }
        drop(listener);

        super::log_info("uterm_server_stopping");
        self.state.begin_shutdown();
        boot.shutdown().await;
        // Every place is free again once the last connection and WebSocket is
        // done. Whatever is left after the timeout is abandoned.
        let drained = async {
            let _ = slots.acquire_many(MAX_CONNECTIONS).await;
            while loops.join_next().await.is_some() {}
        };
        if tokio::time::timeout(DRAIN_TIMEOUT, drained).await.is_err() {
            super::log_warn("uterm_server_drain_timed_out");
        }
        loops.shutdown().await;
        self.state.hub.shutdown().await;
        if let Some(telemetry) = &self.state.telemetry {
            telemetry.drain(TELEMETRY_DRAIN_TIMEOUT).await;
        }
        super::audit::checkpoint(&self.state).await;
    }

    async fn accept(
        &self,
        listener: &TcpListener,
        slots: &Arc<Semaphore>,
        mut stop: std::pin::Pin<&mut impl Future<Output = ()>>,
    ) {
        loop {
            let accepted = async {
                // The semaphore is never closed.
                let slot = Arc::clone(slots).acquire_owned().await.ok();
                (slot, listener.accept().await)
            };
            let (slot, stream, peer) = tokio::select! {
                biased;
                () = &mut stop => return,
                (slot, accepted) = accepted => match accepted {
                    Ok((stream, peer)) => (slot, stream, peer),
                    Err(error) => {
                        super::log_warn(&format!("accept_failed error={error}"));
                        tokio::time::sleep(ACCEPT_RETRY).await;
                        continue;
                    }
                }
            };
            let slot = slot.map(|permit| Slot(Arc::new(permit)));
            // Terminal output is many small writes; do not hold them back.
            let _ = stream.set_nodelay(true);
            self.spawn_connection(stream, peer, slot);
        }
    }

    fn spawn_connection(&self, stream: TcpStream, peer: SocketAddr, slot: Option<Slot>) {
        let site = Arc::clone(&self.site);
        let stream = Watched::new(stream);
        let sender = stream.sender();
        let service = service_fn(move |request: hyper::Request<Incoming>| {
            let mut request = request.map(Body::new);
            request.extensions_mut().insert(Peer(peer));
            request.extensions_mut().insert(sender.clone());
            if let Some(slot) = &slot {
                request.extensions_mut().insert(slot.clone());
            }
            let site = Arc::clone(&site);
            async move { Ok::<Response, std::convert::Infallible>(site.handle(request).await) }
        });
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_TIMEOUT)
            .max_buf_size(MAX_HEAD_BYTES)
            // A client that has sent all it will still gets its answer.
            .half_close(true)
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades();
        let mut stop = self.state.stop_signal();
        tokio::spawn(async move {
            tokio::pin!(connection);
            let stopping = async {
                // Fails only once the server itself is gone.
                let _ = stop.wait_for(|stop| *stop).await;
            };
            // A connection the client broke needs no answer.
            tokio::select! {
                _ = connection.as_mut() => return,
                () = stopping => connection.as_mut().graceful_shutdown(),
            }
            let _ = connection.await;
        });
    }
}

/// Runs the boot hook, waiting at most `timeout`. One that takes longer goes on
/// in `boot`: a connector that will not dial must not keep every other
/// route unanswered.
pub(super) async fn run_on_started(state: &AppState, timeout: Duration, boot: &mut JoinSet<()>) {
    let Some(hook) = &state.on_started else {
        return;
    };
    let (done, finished) = tokio::sync::oneshot::channel::<()>();
    let step = hook(state.clone());
    boot.spawn(async move {
        step.await;
        drop(done);
    });
    // Either way the sender is dropped, also when the hook panics.
    if tokio::time::timeout(timeout, finished).await.is_err() {
        super::log_warn("uterm_server_boot_slow: serving before the boot step is done");
    }
}
