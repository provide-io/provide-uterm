// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The clients of embedded sessions, and the hub: what each is bounded by, and
//! the order of what clients are given.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod embed_support;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use embed_support::{attach, connected, next, soon};
use proptest::prelude::*;
use provide_uterm::embed::*;

#[tokio::test]
async fn clients_come_and_go() {
    let (session, _upstream) = connected(SessionOptions::default()).await;
    let client = attach(&session, "c1").await;
    let twice = session.attach_client(ClientMetadata::new("c1")).await;
    assert_eq!(
        twice.unwrap_err().to_string(),
        "client already attached: c1"
    );
    assert!(client.is_attached());
    session
        .send_to_clients(b"queued", &ClientFilter::default())
        .await
        .unwrap();
    session.detach_client("c1").await.unwrap();
    session.detach_client("c1").await.unwrap();
    assert!(!client.is_attached());
    assert_eq!(next(&client).await, b"queued");
    for _ in 0..2 {
        let end = soon(client.receive()).await;
        assert!(matches!(end, Err(EmbedError::ClientClosed)));
    }

    // The id is free again; a dropped handle frees it as well.
    drop(attach(&session, "c1").await);
    let last = attach(&session, "c1").await;
    let waiting = tokio::spawn(async move { last.receive().await });
    tokio::task::yield_now().await;
    session.close().await.unwrap();
    let end = soon(waiting).await.unwrap();
    assert!(matches!(end, Err(EmbedError::ClientClosed)));
}

#[tokio::test]
async fn a_full_queue_does_as_its_client_says() {
    let session = Hub::new()
        .create_session(SessionOptions::default())
        .unwrap();
    let mut clients = Vec::new();
    for (policy, capacity) in [
        (BackpressurePolicy::DropOldest, 2),
        (BackpressurePolicy::DropNewest, 2),
        (BackpressurePolicy::Disconnect, 2),
        (BackpressurePolicy::DropOldest, 0),
    ] {
        let metadata = ClientMetadata {
            backpressure: policy,
            queue_capacity: capacity,
            ..ClientMetadata::new(format!("{policy:?} {capacity}"))
        };
        clients.push(session.attach_client(metadata).await.unwrap());
    }
    for unit in [b"1", b"2", b"3"] {
        session
            .send_to_clients(unit, &ClientFilter::default())
            .await
            .unwrap();
    }
    let attached: Vec<_> = clients.iter().map(ClientHandle::is_attached).collect();
    assert_eq!(attached, [true, true, false, true]);
    session.close().await.unwrap();
    for (client, want) in clients.iter().zip([&b"23"[..], b"12", b"12", b"3"]) {
        let mut got = Vec::new();
        while let Ok(unit) = soon(client.receive()).await {
            got.extend(unit);
        }
        assert_eq!(got, want, "{}", client.client_id());
    }
}

#[tokio::test]
async fn options_are_checked() {
    type Change = fn(&mut SessionOptions);
    let changes: [(&str, Change); 7] = [
        ("session_id", |o| o.session_id = Some(String::new())),
        ("session_id", |o| {
            o.session_id = Some("x".repeat(MAX_ID_BYTES + 1));
        }),
        ("max_clients", |o| o.limits.max_clients = 0),
        ("max_deferred", |o| o.limits.max_deferred = 0),
        ("max_payload_bytes", |o| o.limits.max_payload_bytes = 0),
        ("upstream_timeout", |o| {
            o.limits.upstream_timeout = Duration::ZERO;
        }),
        ("upstream_timeout", |o| {
            o.limits.upstream_timeout = Duration::MAX;
        }),
    ];
    let hub = Hub::new();
    for (option, change) in changes {
        let mut options = SessionOptions::default();
        change(&mut options);
        let error = hub.create_session(options).unwrap_err();
        assert!(matches!(error, EmbedError::InvalidOption { name, .. } if name == option));
    }
    assert_eq!(hub.session_ids().len(), 0);

    let limits = SessionLimits {
        max_clients: 1,
        max_payload_bytes: 4,
        ..SessionLimits::default()
    };
    let (session, upstream) = connected(SessionOptions {
        limits,
        ..SessionOptions::default()
    })
    .await;
    for metadata in [
        ClientMetadata::new(""),
        ClientMetadata::new("x".repeat(MAX_ID_BYTES + 1)),
        ClientMetadata {
            queue_capacity: MAX_QUEUE_CAPACITY + 1,
            ..ClientMetadata::new("c")
        },
    ] {
        let error = session.attach_client(metadata).await.unwrap_err();
        assert!(matches!(error, EmbedError::InvalidOption { .. }));
    }
    let client = attach(&session, "one").await;
    let two = session.attach_client(ClientMetadata::new("two")).await;
    assert_eq!(two.unwrap_err().to_string(), "too many clients (limit 1)");

    let everyone = ClientFilter::default();
    for error in [
        session
            .send_to_clients(b"12345", &everyone)
            .await
            .unwrap_err(),
        session.send_to_upstream(b"12345").await.unwrap_err(),
    ] {
        assert!(matches!(
            error,
            EmbedError::PayloadTooLarge { size: 5, limit: 4 }
        ));
    }
    upstream.push_from_remote(b"12345").unwrap();
    upstream.push_from_remote(b"1234").unwrap();
    assert_eq!(next(&client).await, b"1234");
}

#[test]
fn a_hub_is_bounded() {
    let hub = Hub::new();
    for _ in 0..MAX_SESSIONS {
        hub.create_session(SessionOptions::default()).unwrap();
    }
    let error = hub.create_session(SessionOptions::default()).unwrap_err();
    assert!(matches!(error, EmbedError::LimitReached { .. }));
}

#[tokio::test]
async fn a_memory_upstream_opens_once() {
    let upstream = MemoryUpstream::new();
    assert!(upstream.send(b"early").await.is_err());
    upstream.connect().await.unwrap();
    upstream.send(b"1").await.unwrap();
    upstream.push_from_remote(b"before").unwrap();
    upstream.disconnect().await.unwrap();
    upstream.disconnect().await.unwrap();
    assert!(upstream.push_from_remote(b"after").is_err());
    assert!(upstream.send(b"2").await.is_err());
    assert!(upstream.connect().await.is_err());
    assert_eq!(upstream.receive().await.unwrap(), b"before");
    assert_eq!(upstream.receive().await.unwrap(), b"");
    assert_eq!(upstream.sent(), [b"1"]);

    let upstream = MemoryUpstream::new();
    while upstream.push_from_remote(b"x").is_ok() {}
    let error = upstream.push_from_remote(b"x").unwrap_err();
    assert!(matches!(error, EmbedError::LimitReached { .. }));
}

#[test]
fn a_hub_names_and_finds_sessions() {
    let hub = Hub::new();
    assert_eq!(hub.session_ids().len(), 0);
    let named = |id: &str| SessionOptions {
        session_id: Some(id.into()),
        ..SessionOptions::default()
    };
    hub.create_session(named("embed-1")).unwrap();
    // Not a name that is taken.
    let session = hub.create_session(SessionOptions::default()).unwrap();
    assert_eq!(session.id(), "embed-2");
    assert_eq!(hub.session_ids(), ["embed-1", "embed-2"]);
    let twice = hub.create_session(named("embed-1")).unwrap_err();
    assert_eq!(twice.to_string(), "session already exists: embed-1");
    assert!(hub.remove_session("nobody").is_none());
}

#[test]
fn a_session_carries_what_the_host_gave_it() {
    let policy = DefaultTelnetPolicy {
        terminal_type: "TWGS".into(),
        ..DefaultTelnetPolicy::default()
    };
    let options = SessionOptions {
        telnet_policy: Arc::new(policy),
        services: HashMap::from([("db".to_owned(), Arc::new("g1") as Arc<_>)]),
        ..SessionOptions::default()
    };
    let session = Hub::new().create_session(options).unwrap();
    assert_eq!(*session.service::<&str>("db").unwrap(), "g1");
    assert!(session.service::<String>("db").is_none());
    assert!(session.service::<&str>("cache").is_none());
    assert_eq!(session.telnet_policy().terminal_type(), "TWGS");
}

proptest! {
    /// Each policy is given the units its name promises, in order.
    #[test]
    fn queues_keep_what_they_promise(
        units in proptest::collection::vec(1u8.., 0..40),
        capacity in 0usize..12,
        policy in prop_oneof![
            Just(BackpressurePolicy::DropOldest),
            Just(BackpressurePolicy::DropNewest),
            Just(BackpressurePolicy::Disconnect),
        ],
    ) {
        let room = capacity.max(1).min(units.len());
        let want = match policy {
            BackpressurePolicy::DropOldest => &units[units.len() - room..],
            _ => &units[..room],
        };
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (got, attached) = runtime.block_on(async {
            let session = Hub::new().create_session(SessionOptions::default()).unwrap();
            let metadata = ClientMetadata {
                backpressure: policy,
                queue_capacity: capacity,
                ..ClientMetadata::new("c")
            };
            let client = session.attach_client(metadata).await.unwrap();
            for unit in &units {
                session.send_to_clients(&[*unit], &ClientFilter::default()).await.unwrap();
            }
            let attached = client.is_attached();
            session.close().await.unwrap();
            let mut got = Vec::new();
            while let Ok(unit) = client.receive().await {
                got.extend(unit);
            }
            (got, attached)
        });
        prop_assert_eq!(got, want);
        let dropped = units.len() > capacity.max(1);
        prop_assert_eq!(attached, policy != BackpressurePolicy::Disconnect || !dropped);
    }
}
