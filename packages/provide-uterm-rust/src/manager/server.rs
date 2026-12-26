// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Serving the manager: the entry point the `uterm-manager` binary calls.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{service_fn, Service as _};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use super::app::{create_manager_app, ManagerError};
use super::config::ManagerConfig;
use super::core::{cancelled, ManagerOptions};
use super::log;
use crate::server::places::{self, Places, Slot};

/// Most connections served at once, WebSocket ones included; further ones wait
/// in the backlog.
const MAX_CONNECTIONS: u32 = 1024;
/// How long a client has to send its request headers.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest request head accepted.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// Pause after a failed accept, which usually means too many open files.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// Why the manager stopped running.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// It could not be built.
    #[error(transparent)]
    Manager(#[from] ManagerError),
    /// The address could not be bound, or signals not be handled.
    #[error("cannot serve on {address}: {source}")]
    Serve {
        /// The bind address.
        address: String,
        /// The cause.
        source: io::Error,
    },
}

/// Runs a manager until `SIGINT` or `SIGTERM`, or until nobody needs it any more
/// if it is configured to stop then, and stops every agent and
/// saves the state.
///
/// # Errors
///
/// [`RunError`] when the manager cannot be built or its address bound.
pub async fn run(config: ManagerConfig, options: ManagerOptions) -> Result<(), RunError> {
    let stop = stop_signal().map_err(|source| RunError::Serve {
        address: config.host.clone(),
        source,
    })?;
    run_until(config, options, stop, |_| ()).await
}

/// [`run`], stopped by a future instead of a signal. `ready` is told the
/// address bound, which matters when the configured port is `0`.
///
/// # Errors
///
/// [`RunError`] when the manager cannot be built or its address bound.
pub async fn run_until(
    config: ManagerConfig,
    options: ManagerOptions,
    stop: impl Future<Output = ()>,
    ready: impl FnOnce(std::net::SocketAddr),
) -> Result<(), RunError> {
    let (host, port) = (config.host.trim().to_owned(), config.port);
    let app = create_manager_app(config, options)?;
    let failed = |source| RunError::Serve {
        address: format!("{host}:{port}"),
        source,
    };
    let listener = TcpListener::bind((host.as_str(), port))
        .await
        .map_err(failed)?;
    let address = listener.local_addr().map_err(failed)?;

    let (stopper, stopped) = watch::channel(false);
    let mut loops = app.manager.start_background(&stopped);
    log::info(
        "swarm_manager_starting",
        json!({"host": host, "port": address.port()}),
    );
    ready(address);
    let manager = Arc::clone(&app.manager);
    let stop = async move {
        tokio::select! {
            () = stop => {}
            () = manager.abandoned() => {}
        }
        manager.leave();
    };
    serve(listener, app.router, stop).await;

    log::info("swarm_manager_stopping", json!({}));
    // The loops hold receivers until they see this.
    let _ = stopper.send(true);
    while loops.join_next().await.is_some() {}
    app.manager.shutdown().await;
    Ok(())
}

/// Serves `router` until `stop`, then lets requests in flight finish.
pub async fn serve(listener: TcpListener, router: Router, stop: impl Future<Output = ()>) {
    let places = Places::new(MAX_CONNECTIONS);
    let (stopper, stopped) = watch::channel(false);
    tokio::pin!(stop);
    loop {
        let accepted = async {
            let slot = places.take().await;
            (slot, listener.accept().await)
        };
        let (slot, stream) = tokio::select! {
            biased;
            () = &mut stop => break,
            (slot, accepted) = accepted => match accepted {
                Ok((stream, _)) => (slot, stream),
                Err(error) => {
                    log::warn("accept_failed", json!({"error": error.to_string()}));
                    tokio::time::sleep(ACCEPT_RETRY).await;
                    continue;
                }
            }
        };
        serve_connection(stream, router.clone(), slot, stopped.clone());
    }
    drop(listener);
    let _ = stopper.send(true);
    if places.drain().await {
        log::warn("swarm_manager_drain_timed_out", json!({}));
    }
}

fn serve_connection(
    stream: TcpStream,
    router: Router,
    slot: Slot,
    mut stop: watch::Receiver<bool>,
) {
    let router = TowerToHyperService::new(router);
    let place = Some(slot.clone());
    let service = service_fn(move |request: hyper::Request<Incoming>| {
        let mut request: Request = request.map(Body::new);
        request.extensions_mut().insert(slot.clone());
        router.call(request)
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .max_buf_size(MAX_HEAD_BYTES)
        // A client that has sent all it will still gets its answer.
        .half_close(true)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    places::spawn(place, async move {
        tokio::pin!(connection);
        // A connection the client broke needs no answer.
        tokio::select! {
            _ = connection.as_mut() => return,
            () = cancelled(&mut stop) => connection.as_mut().graceful_shutdown(),
        }
        let _ = connection.await;
    });
}

#[cfg(unix)]
fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

#[cfg(not(unix))]
fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}
