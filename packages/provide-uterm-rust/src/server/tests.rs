// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//! What cannot be seen from outside: the boot timeout and the presence queue.

use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::serve::run_on_started;
use super::{MemoryRegistry, ServerBuilder, ServerCore, StartedHook, ON_STARTED_TIMEOUT};
use crate::hub::new_real_clock;
use crate::serverconfig::UtermServerConfig;

fn builder() -> ServerBuilder {
    let config = UtermServerConfig::default();
    let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    ServerBuilder::new(config, core, Arc::new(MemoryRegistry::new())).test_mode(false)
}

/// Go `TestOnStartedDoesNotBlockServingForever` and `TestOnStartedIsOptional`.
#[tokio::test(start_paused = true)]
async fn a_boot_step_is_waited_for_only_so_long() {
    let mut loops = JoinSet::new();
    let started = Instant::now();
    let server = builder().build();
    run_on_started(server.state(), ON_STARTED_TIMEOUT, &mut loops).await;
    assert_eq!(started.elapsed(), Duration::ZERO);

    let slow: StartedHook = Arc::new(|_| tokio::time::sleep(Duration::from_secs(60)).boxed());
    let server = builder().on_started(slow).build();
    run_on_started(server.state(), ON_STARTED_TIMEOUT, &mut loops).await;
    assert_eq!(started.elapsed(), ON_STARTED_TIMEOUT);
    // It goes on in the background.
    assert!(loops.join_next().await.is_some_and(|ended| ended.is_ok()));
    assert_eq!(started.elapsed(), Duration::from_secs(60));
}

#[tokio::test]
async fn presence_is_broadcast_in_order_and_bounded() {
    use super::presence::PresenceBroadcaster;
    use crate::deckmux::{Broadcaster as _, Message};
    use crate::hub::{BrowserConn, BrowserSocket, Role, SocketError};

    struct Sink(tokio::sync::mpsc::UnboundedSender<String>);

    #[async_trait::async_trait]
    impl BrowserSocket for Sink {
        async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
            let sent = self.0.send(payload.to_owned());
            sent.map_err(|_| SocketError("gone".to_owned()))
        }
    }

    let server = builder().build();
    let hub = server.state().hub.clone();
    let (sender, mut received) = tokio::sync::mpsc::unbounded_channel();
    let browser = BrowserConn::new(Sink(sender));
    hub.register_browser("w", &browser, Role::Viewer, false)
        .await
        .unwrap();

    let broadcaster = PresenceBroadcaster::new(hub.clone());
    let message = |n: u32| {
        let kind = ("type".to_owned(), "presence_update".into());
        Message::from_iter([kind, ("n".to_owned(), n.into())])
    };
    // Nothing is sent before this task yields, so the queue fills up.
    let accepted = (0..1000)
        .take_while(|n| broadcaster.broadcast("w", &message(*n)).is_ok())
        .count();
    assert_eq!(accepted, 256);
    for n in 0..accepted {
        let sent = tokio::time::timeout(Duration::from_secs(10), received.recv());
        let sent = sent.await.unwrap().unwrap();
        assert!(sent.ends_with(&format!("\"n\":{n}}}")), "{sent}");
    }
    // Emptied, the queue takes messages again.
    tokio::task::yield_now().await;
    assert!(broadcaster.broadcast("w", &message(0)).is_ok());
    hub.shutdown().await;
}
