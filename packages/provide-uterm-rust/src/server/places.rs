// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The places a server has for connections. Whoever serves one holds its place
//! until it is over, so that a server that stops can wait for them all.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

/// How long requests and WebSocket connections have to finish when the server
/// stops. Whatever is still open then is ended.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long those that are ended have to let go of what they hold.
const LET_GO: Duration = Duration::from_secs(1);

/// All of them.
pub(crate) struct Places {
    count: u32,
    free: Arc<Semaphore>,
    ended: watch::Sender<bool>,
}

/// A connection's place. A WebSocket outlives the connection it began on, so it
/// takes the place along.
#[derive(Clone)]
pub(crate) struct Slot {
    ended: watch::Receiver<bool>,
    _place: Arc<OwnedSemaphorePermit>,
}

impl Places {
    pub(crate) fn new(count: u32) -> Self {
        Self {
            count,
            free: Arc::new(Semaphore::new(count as usize)),
            ended: watch::Sender::new(false),
        }
    }

    /// Waits for a free one.
    pub(crate) async fn take(&self) -> Slot {
        let Ok(place) = Arc::clone(&self.free).acquire_owned().await else {
            // The semaphore is never closed.
            return std::future::pending().await;
        };
        Slot {
            ended: self.ended.subscribe(),
            _place: Arc::new(place),
        }
    }

    /// Waits until every connection is over, for [`DRAIN_TIMEOUT`] at most, and
    /// ends those that are not. Says whether there were any.
    pub(crate) async fn drain(&self) -> bool {
        if timeout(DRAIN_TIMEOUT, self.all_free()).await.is_ok() {
            return false;
        }
        self.ended.send_replace(true);
        let _ = timeout(LET_GO, self.all_free()).await;
        true
    }

    async fn all_free(&self) {
        let _ = self.free.acquire_many(self.count).await;
    }
}

/// Runs `serve` on its own, in the place of the connection it is about, until it
/// is done or ended. One that was not counted has no place.
pub(crate) fn spawn(slot: Option<Slot>, serve: impl Future<Output = ()> + Send + 'static) {
    match slot {
        Some(slot) => tokio::spawn(slot.hold(serve)),
        None => tokio::spawn(serve),
    };
}

impl Slot {
    async fn hold(self, serve: impl Future<Output = ()>) {
        let mut ended = self.ended.clone();
        tokio::select! {
            () = serve => {}
            // Fails when the server is gone, which ended nobody.
            Ok(_) = ended.wait_for(|ended| *ended) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use tokio::time::{sleep, Instant};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_ends_by_itself_is_waited_for() {
        let places = Places::new(2);
        let long = Duration::from_secs(9);
        spawn(Some(places.take().await), sleep(long));
        spawn(Some(places.take().await), async {});
        let begun = Instant::now();
        assert!(!places.drain().await);
        assert_eq!(begun.elapsed().as_secs(), long.as_secs());
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_goes_on_is_ended() {
        let places = Places::new(1);
        let held = Arc::new(());
        let holds = Arc::clone(&held);
        spawn(Some(places.take().await), async move {
            pending::<()>().await;
            drop(holds);
        });
        assert!(timeout(DRAIN_TIMEOUT, places.take()).await.is_err());
        let begun = Instant::now();
        assert!(places.drain().await);
        assert_eq!(begun.elapsed().as_secs(), DRAIN_TIMEOUT.as_secs());
        assert_eq!(Arc::strong_count(&held), 1, "it is gone");
    }

    /// The task keeps its place and nobody else may have it, so the server is
    /// not held up for longer than it takes to let go.
    #[tokio::test(start_paused = true)]
    async fn a_place_that_is_kept_holds_nobody_up_for_ever() {
        let places = Places::new(1);
        let _kept = places.take().await;
        let begun = Instant::now();
        assert!(places.drain().await);
        assert_eq!(
            begun.elapsed().as_secs(),
            (DRAIN_TIMEOUT + LET_GO).as_secs()
        );
    }
}
