// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `base_test.go`.

use super::super::{ConnectorError, MAX_EVENTS};
use super::*;
use crate::session::Snapshot;
use crate::transports::{CloseInitiator, TransportClose, TransportClosedError};

#[tokio::test]
async fn a_connector_starts_sends_and_stops() {
    let fake = Arc::new(Fake::default());
    let connector = fake_connector(&fake, InputMode::Open);
    assert!(!connector.is_connected() && connector.session().is_none());
    assert_eq!(connector.snapshot(), Snapshot::default());
    connector.handle_input("early").await.expect("dropped");

    connector.start().await.expect("start");
    assert!(connector.is_connected() && connector.session().is_some());
    connector.start().await.expect("start again");
    assert_eq!(fake.connects.load(Ordering::SeqCst), 1);
    connector.handle_input("hello").await.expect("input");
    assert_eq!(*lock(&fake.sent), [b"hello"]);

    connector.stop().await.expect("stop");
    assert!(!connector.is_connected() && connector.session().is_none());
    connector.stop().await.expect("stop again");
    assert_eq!(fake.disconnects.load(Ordering::SeqCst), 1);
    connector.handle_input("late").await.expect("dropped");
    assert_eq!(lock(&fake.sent).len(), 1);
    assert!(connector.capture_state().is_none());
}

#[tokio::test]
async fn output_is_kept_as_events_and_drawn() {
    let fake = Arc::new(Fake::default());
    let connector = fake_connector(&fake, InputMode::Open);
    connector.start().await.expect("start");
    fake.queue(Ok(b"banner \xcd\r\n".to_vec()));
    shows(&connector, "banner ═").await;
    let events = connector.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, b"banner \xcd\r\n");
    assert!(events[0].ts > 1.7e9);

    connector.clear();
    assert_eq!(connector.events().len(), 0);
    assert_eq!(connector.snapshot().screen.trim(), "");
    assert!(connector.analysis().contains("\nbytes_received: 10\n"));
}

#[test]
fn only_the_newest_events_are_kept() {
    let connector = fake_connector(&Arc::default(), InputMode::Open);
    for n in 0..MAX_EVENTS + 50 {
        lock(connector.output()).push(n.to_string().as_bytes());
    }
    let events = connector.events();
    assert_eq!(events.len(), MAX_EVENTS);
    assert_eq!(events[0].data, b"50");
}

#[test]
fn controls_and_modes() {
    let connector = fake_connector(&Arc::default(), InputMode::Hijack);
    let shows = |mode: &str, paused: &str| {
        let want = format!("\ninput_mode: {mode}\npaused: {paused}\n");
        assert!(connector.analysis().contains(&want), "want {want:?}");
    };
    shows("hijack", "False");
    connector.handle_control("pause");
    shows("hijack", "True");
    for ignored in ["step", "rewind", ""] {
        connector.handle_control(ignored);
    }
    shows("hijack", "True");
    connector.handle_control("resume");
    shows("hijack", "False");

    connector.handle_control("pause");
    connector.set_mode("hijack").expect("a mode");
    shows("hijack", "True");
    let error = connector.set_mode("bogus").expect_err("no such mode");
    assert_eq!(error.to_string(), "invalid mode: bogus");
    shows("hijack", "True");
    connector.set_mode("open").expect("a mode");
    shows("open", "False");
}

#[tokio::test]
async fn a_refused_start_leaves_it_stopped() {
    let fake = Arc::new(Fake::default());
    fake.refuses.store(true, Ordering::SeqCst);
    let connector = fake_connector(&fake, InputMode::Open);
    let error = connector.start().await.expect_err("refused");
    assert_eq!(error.to_string(), "boom");
    assert!(!connector.is_connected() && connector.session().is_none());
}

/// Go's `Start` does nothing here: it only looks at whether it was stopped.
#[tokio::test]
async fn a_start_after_the_upstream_hung_up_connects_anew() {
    let fake = Arc::new(Fake::default());
    let connector = fake_connector(&fake, InputMode::Open);
    connector.start().await.expect("start");
    let close = TransportClose::new(CloseInitiator::Remote);
    fake.queue(Err(TransportClosedError::new("gone", close).into()));
    eventually("the end", || !connector.is_connected()).await;
    // Its last screen can still be read, but nothing can be sent.
    assert!(connector.session().is_some());
    connector.handle_input("late").await.expect("dropped");
    assert!(lock(&fake.sent).is_empty());

    connector.start().await.expect("start");
    assert!(connector.is_connected());
    assert_eq!(fake.connects.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_dropped_connector_lets_go_of_its_transport() {
    let fake = Arc::new(Fake::default());
    let connector = fake_connector(&fake, InputMode::Open);
    connector.start().await.expect("start");
    drop(connector);
    eventually("the transport is free", || Arc::strong_count(&fake) == 1).await;
}

/// The corpus's `blocked_peer`, `unknown_peer` and `private_peer_*`: what was
/// reached is judged, not only what was asked for.
#[tokio::test]
async fn a_peer_at_a_blocked_address_is_disconnected() {
    for (peer, block_internal, blocked) in [
        (Some("169.254.169.254"), false, true),
        (Some("10.0.0.1"), true, true),
        (Some("10.0.0.1"), false, false),
        (Some("8.8.8.8"), true, false),
        (None, false, false),
    ] {
        let fake = Arc::new(Fake {
            peer: peer.map(|peer| peer.parse().expect("an address")),
            ..Fake::default()
        });
        // The name, which rebound since, was fine when it was checked.
        let dialed = target(block_internal).dial_unchecked(&fake).await;
        assert_eq!(dialed.is_err(), blocked, "{peer:?} {block_internal}");
        let disconnects = fake.disconnects.load(Ordering::SeqCst);
        assert_eq!(disconnects, usize::from(blocked));
        if let Err(error) = dialed {
            let error = ConnectorError::from(error);
            assert!(matches!(error, ConnectorError::Blocked(_)), "{error:?}");
            assert!(error.to_string().starts_with("connector peer '"));
        }
    }
}

#[tokio::test]
async fn a_blocked_target_is_not_dialed() {
    let fake = Arc::new(Fake::default());
    let error = target(true).dial(&fake).await.expect_err("internal");
    assert_eq!(
        ConnectorError::from(error).to_string(),
        "connector target '127.0.0.1' resolves to a blocked internal address"
    );
    assert_eq!(fake.connects.load(Ordering::SeqCst), 0);
}
