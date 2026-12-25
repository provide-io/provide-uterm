// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Serving the manager: the entry point the `uterm-manager` binary calls.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};

use super::app::{create_manager_app, ManagerError};
use super::config::ManagerConfig;
use super::core::ManagerOptions;
use super::log;

/// Most connections served at once; further ones wait in the backlog.
const MAX_CONNECTIONS: usize = 1024;
/// How long a client has to send its request headers.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest request head accepted.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// How long requests in flight have to finish at shutdown.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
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

/// Runs a manager until `SIGINT` or `SIGTERM`, then stops every agent and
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
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let connections = GracefulShutdown::new();
    tokio::pin!(stop);
    loop {
        let accepted = async {
            // The semaphore is never closed.
            let slot = Arc::clone(&slots).acquire_owned().await.ok();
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
        let connection = connections.watch(connection(stream, router.clone()));
        tokio::spawn(async move {
            // A connection the client broke needs no answer.
            let _ = connection.await;
            drop(slot);
        });
    }
    drop(listener);
    // Whatever is still running after the timeout is abandoned.
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, connections.shutdown()).await;
}

type Connection = http1::Connection<TokioIo<TcpStream>, TowerToHyperService<Router>>;

fn connection(stream: TcpStream, router: Router) -> Connection {
    http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .max_buf_size(MAX_HEAD_BYTES)
        // A client that has sent all it will still gets its answer.
        .half_close(true)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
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
