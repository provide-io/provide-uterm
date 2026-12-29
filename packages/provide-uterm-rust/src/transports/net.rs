// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Shared plumbing: deadlines, dialing and the "connection is over" signal.

use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::Instant;

use super::close::{CloseInitiator, TransportClose};
use super::error::TransportError;

/// Locks a mutex whose holders never leave it half-updated, so a poisoned one
/// is still sound to use.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A point in time that a sequence of waits shares. `None` is "never": the
/// caller's timeout was too large to represent.
#[derive(Clone, Copy)]
pub(super) struct Deadline(Option<Instant>);

impl Deadline {
    pub(super) fn after(timeout: Duration) -> Self {
        Self(Instant::now().checked_add(timeout))
    }

    /// Runs `future` until the deadline; `None` if it passed. The future is
    /// polled at least once, so a zero timeout still picks up ready data.
    pub(super) async fn limit<F: Future>(self, future: F) -> Option<F::Output> {
        match self.0 {
            Some(at) => tokio::time::timeout_at(at, future).await.ok(),
            None => Some(future.await),
        }
    }
}

/// Resolves once `flag` is set, or its sender is gone.
pub(super) async fn raised(flag: &mut watch::Receiver<bool>) {
    // An error means the sender is gone, which ends the connection too.
    let _ = flag.wait_for(|set| *set).await;
}

/// How a connection ended, once it has. The first close observed is the one
/// that sticks: what follows is its consequence.
#[derive(Default)]
pub(super) struct CloseSignal(watch::Sender<Option<TransportClose>>);

impl CloseSignal {
    /// Records `close` unless the connection had already ended.
    pub(super) fn raise(&self, close: TransportClose) {
        self.0.send_if_modified(|slot| {
            let first = slot.is_none();
            if first {
                *slot = Some(close);
            }
            first
        });
    }

    /// The close, if the connection has ended.
    pub(super) fn get(&self) -> Option<TransportClose> {
        self.0.borrow().clone()
    }

    /// Waits for the connection to end.
    pub(super) async fn wait(&self) -> TransportClose {
        let mut signal = self.0.subscribe();
        let close = signal
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|slot| slot.clone());
        // Never absent: `self` holds the sender, and the wait is for `Some`.
        close.unwrap_or_else(|| TransportClose::new(CloseInitiator::Unknown))
    }
}

/// How long what the peer said last is still received after a failed send, if
/// the reading does not end by itself.
const LAST_OUTPUT: Duration = Duration::from_secs(2);

/// A send that failed. Nothing more can be sent then, but what the peer said
/// before that can still be received.
#[derive(Default)]
pub(super) struct SendFailure(watch::Sender<Option<(TransportClose, Deadline)>>);

impl SendFailure {
    /// Records `close` unless a send had already failed.
    pub(super) fn note(&self, close: TransportClose) {
        self.0.send_if_modified(|slot| {
            let first = slot.is_none();
            if first {
                *slot = Some((close, Deadline::after(LAST_OUTPUT)));
            }
            first
        });
    }

    /// Whether a send has failed.
    pub(super) fn is_noted(&self) -> bool {
        self.0.borrow().is_some()
    }

    /// Waits for a send to fail and for the time to pass that is left to the
    /// peer's last output then.
    pub(super) async fn given_up(&self) -> TransportClose {
        let mut signal = self.0.subscribe();
        let failed = signal.wait_for(Option::is_some).await;
        let failed = failed.ok().and_then(|slot| slot.clone());
        // Never absent: see `CloseSignal::wait`.
        let Some((close, deadline)) = failed else {
            return TransportClose::new(CloseInitiator::Unknown);
        };
        let _ = deadline.limit(std::future::pending::<()>()).await;
        close
    }
}

/// `host:port`, with an IPv6 literal bracketed.
pub(super) fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Opens a TCP connection with Nagle's algorithm off (keystrokes are small
/// and must not wait for more).
pub(super) async fn dial(host: &str, port: u16, target: &str) -> Result<TcpStream, TransportError> {
    let connect = async {
        let stream = TcpStream::connect((host, port)).await?;
        stream.set_nodelay(true)?;
        Ok::<_, std::io::Error>(stream)
    };
    connect.await.map_err(|source| TransportError::Connect {
        target: target.to_owned(),
        source: source.into(),
    })
}

/// Bounds a whole connection attempt.
pub(super) async fn within<T>(
    timeout: Duration,
    target: &str,
    attempt: impl Future<Output = Result<T, TransportError>>,
) -> Result<T, TransportError> {
    Deadline::after(timeout)
        .limit(attempt)
        .await
        .unwrap_or_else(|| {
            Err(TransportError::ConnectTimeout {
                target: target.to_owned(),
                timeout,
            })
        })
}
