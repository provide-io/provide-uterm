// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a connection held is given back when it ends, whatever becomes of its
//! handler (Python `bridge/routes/departure.py`).

use std::future::Future;
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::hub::TermHub;

/// For how long a handler stays with what is left to do. Most of it is telling
/// the others of the session, and one of them may take nothing.
const LIMIT: Duration = Duration::from_secs(5);

/// Begins `departure` at once, and waits for it in the future it returns.
///
/// Whoever drops that, or waits for longer than the limit, leaves the departure
/// to the hub, which ends it when it shuts down.
pub(in crate::server) fn see_through(
    hub: &TermHub,
    departure: impl Future<Output = ()> + Send + 'static,
) -> impl Future<Output = ()> + Send + 'static {
    let (done, is_done) = oneshot::channel::<()>();
    hub.spawn_background(async move {
        departure.await;
        // Nobody may wait any more.
        let _ = done.send(());
    });
    async move {
        // Over as well if the departure panicked.
        let _ = timeout(LIMIT, is_done).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::Notify;
    use tokio::time::Instant;

    use super::{see_through, LIMIT};
    use crate::hub::{TermHub, TermHubConfig};

    #[tokio::test(start_paused = true)]
    async fn a_departure_does_not_need_anybody_who_waits() {
        let hub = TermHub::new(TermHubConfig::default()).unwrap();
        let (go_on, left) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let depart = || {
            let (go_on, left) = (Arc::clone(&go_on), Arc::clone(&left));
            async move {
                go_on.notified().await;
                left.notify_one();
            }
        };
        drop(see_through(&hub, depart()));
        go_on.notify_one();
        left.notified().await;

        // Nor one who waits in vain for longer than the limit.
        let began = Instant::now();
        see_through(&hub, depart()).await;
        assert_eq!(began.elapsed(), LIMIT);
        go_on.notify_one();
        left.notified().await;

        // It is waited for as long as it takes.
        let began = Instant::now();
        go_on.notify_one();
        see_through(&hub, depart()).await;
        assert_eq!(began.elapsed(), std::time::Duration::ZERO);
        left.notified().await;
        see_through(&hub, async { panic!("on purpose") }).await;
        assert_eq!(began.elapsed(), std::time::Duration::ZERO);
    }
}
