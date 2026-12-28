// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Embedded sessions: the unit tests of the Go and Python ports, and what this
//! one bounds.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod embed_support;

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use embed_support::{attach, connected, next, soon};
use provide_uterm::embed::*;

/// Answers from two scripts, and passes everything once they run out.
#[derive(Default)]
struct Script {
    upstream: Mutex<VecDeque<InterceptResult>>,
    client: Mutex<VecDeque<InterceptResult>>,
}

impl Script {
    fn upstream(&self, result: InterceptResult) {
        self.upstream.lock().unwrap().push_back(result);
    }

    fn client(&self, result: InterceptResult) {
        self.client.lock().unwrap().push_back(result);
    }
}

#[async_trait]
impl ByteInterceptor for Script {
    async fn on_upstream(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Ok(self
            .upstream
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default())
    }

    async fn on_client(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Ok(self.client.lock().unwrap().pop_front().unwrap_or_default())
    }
}

fn options(interceptor: Arc<dyn ByteInterceptor>) -> SessionOptions {
    SessionOptions {
        interceptor,
        ..SessionOptions::default()
    }
}

type Phases = Arc<Mutex<Vec<(SessionLifecycle, String)>>>;

fn watch(session: &Session) -> Phases {
    let phases = Phases::default();
    let seen = Arc::clone(&phases);
    session.on_lifecycle(move |phase, detail| {
        seen.lock().unwrap().push((phase, detail.to_owned()));
    });
    phases
}

/// Waits until the upstream is lost, and returns why.
fn lost(session: &Session) -> impl Future<Output = String> {
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    session.on_lifecycle(move |phase, detail| {
        if phase == SessionLifecycle::UpstreamLost {
            let _ = tell.send(detail.to_owned());
        }
    });
    async move { soon(told.recv()).await.unwrap() }
}

#[tokio::test]
async fn units_reach_the_clients_and_the_upstream() {
    let hub = Hub::new();
    let named = SessionOptions {
        session_id: Some("s1".into()),
        ..SessionOptions::default()
    };
    let session = hub.create_session(named).unwrap();
    assert_eq!(hub.session("s1").unwrap().id(), "s1");
    let upstream = Arc::new(MemoryUpstream::new());
    session.connect_upstream(upstream.clone()).await.unwrap();

    let mut standard = ClientMetadata::new("std");
    standard.tags.insert("standard".into());
    standard.attributes.insert("shell".into(), "zsh".into());
    let standard = session.attach_client(standard).await.unwrap();
    assert_eq!(standard.client_id(), "std");
    assert_eq!(standard.metadata().attributes["shell"], "zsh");
    let deaf = attach(&session, "deaf").await;

    upstream.push_from_remote(b"HELLO").unwrap();
    assert_eq!(next(&standard).await, b"HELLO");
    assert_eq!(next(&deaf).await, b"HELLO");
    let only = ClientFilter {
        require_any_tag: vec!["standard".into()],
        ..ClientFilter::default()
    };
    session.send_to_clients(b"X", &only).await.unwrap();
    session
        .send_to_clients(b"Y", &ClientFilter::default())
        .await
        .unwrap();
    assert_eq!(next(&standard).await, b"X");
    assert_eq!(next(&deaf).await, b"Y");

    session.send_to_upstream(b"CMD").await.unwrap();
    session.send_to_upstream(b"").await.unwrap();
    assert_eq!(upstream.sent(), [b"CMD"]);
    session.close().await.unwrap();
    assert!(!upstream.is_connected());
    assert!(hub.remove_session("s1").is_some());
    assert!(hub.session("s1").is_none());
}

#[tokio::test]
async fn the_interceptor_decides() {
    let script = Arc::new(Script::default());
    let (session, upstream) = connected(options(script.clone())).await;
    let client = attach(&session, "c1").await;

    script.upstream(InterceptResult::Consume);
    script.upstream(InterceptResult::Replace(b"REP".to_vec()));
    script.upstream(InterceptResult::Replace(Vec::new()));
    script.upstream(InterceptResult::Inject(b"INJ".to_vec()));
    script.upstream(InterceptResult::Pass);
    script.upstream(InterceptResult::Defer);
    for unit in [
        "CONSUMED", "REPLACED", "EMPTIED", "INJECTED", "LATER", "NOW",
    ] {
        upstream.push_from_remote(unit.as_bytes()).unwrap();
    }
    for want in ["REP", "INJ", "NOW"] {
        assert_eq!(next(&client).await, want.as_bytes());
    }
    session.flush_deferred().await.unwrap();
    assert_eq!(next(&client).await, b"LATER");

    script.client(InterceptResult::Consume);
    script.client(InterceptResult::Inject(b"INJ".to_vec()));
    script.client(InterceptResult::Pass);
    script.client(InterceptResult::Defer);
    for unit in ["CONSUMED", "INJECTED", "LATER", "NOW"] {
        session.send_to_upstream(unit.as_bytes()).await.unwrap();
    }
    assert_eq!(upstream.sent(), [&b"INJ"[..], b"NOW"]);
    session.flush_deferred().await.unwrap();
    assert_eq!(upstream.sent().last().unwrap(), b"LATER");
}

struct AlwaysDefer;

#[async_trait]
impl ByteInterceptor for AlwaysDefer {
    async fn on_upstream(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Ok(InterceptResult::Defer)
    }

    async fn on_client(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Ok(InterceptResult::Defer)
    }
}

#[tokio::test]
async fn what_is_deferred_again_is_dropped() {
    let limits = SessionLimits {
        max_deferred: 2,
        ..SessionLimits::default()
    };
    let (session, upstream) = connected(SessionOptions {
        limits,
        ..options(Arc::new(AlwaysDefer))
    })
    .await;
    // The second flush has room for two again, so the first dropped both.
    for _ in 0..2 {
        for unit in [b"1", b"2"] {
            session.send_to_upstream(unit).await.unwrap();
        }
        let full = session.send_to_upstream(b"3").await.unwrap_err();
        assert_eq!(full.to_string(), "too many deferred units (limit 2)");
        soon(session.flush_deferred()).await.unwrap();
    }
    assert_eq!(upstream.sent().len(), 0);
}

struct AlwaysInject;

#[async_trait]
impl ByteInterceptor for AlwaysInject {
    async fn on_upstream(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Ok(InterceptResult::Inject(b"again".to_vec()))
    }

    async fn on_client(
        &self,
        context: &mut InterceptContext<'_>,
    ) -> Result<InterceptResult, BoxError> {
        if context.data == b"send" {
            context.send_to_upstream(b"send").await?;
        }
        Ok(InterceptResult::Inject(b"again".to_vec()))
    }
}

#[tokio::test]
async fn nesting_is_bounded() {
    let (session, _upstream) = connected(options(Arc::new(AlwaysInject))).await;
    let error = soon(session.send_to_upstream(b"x")).await.unwrap_err();
    assert!(matches!(
        error,
        EmbedError::TooDeep {
            limit: MAX_PIPELINE_DEPTH
        }
    ));
    let error = soon(session.send_to_upstream(b"send")).await.unwrap_err();
    assert_eq!(error.to_string(), "interceptor failed");
}

/// Answers every `PING`, and tries to call the session it runs in.
#[derive(Default)]
struct Reenter {
    session: OnceLock<Session>,
}

#[async_trait]
impl ByteInterceptor for Reenter {
    async fn on_upstream(
        &self,
        context: &mut InterceptContext<'_>,
    ) -> Result<InterceptResult, BoxError> {
        assert_eq!(context.direction, ByteDirection::UpstreamToApp);
        if context.data == b"PING" {
            context.send_to_upstream(b"PONG").await?;
        }
        let session = self.session.get().unwrap();
        for error in [
            session.send_to_upstream(b"x").await.unwrap_err(),
            session.flush_deferred().await.unwrap_err(),
            session.detach_client("c").await.unwrap_err(),
            session.close().await.unwrap_err(),
        ] {
            assert!(matches!(error, EmbedError::Reentrant));
        }
        Ok(InterceptResult::Pass)
    }

    async fn on_client(
        &self,
        context: &mut InterceptContext<'_>,
    ) -> Result<InterceptResult, BoxError> {
        assert_eq!(context.direction, ByteDirection::ClientToUpstream);
        Ok(InterceptResult::Replace(
            [context.session_id.as_bytes(), b":", context.data].concat(),
        ))
    }
}

#[tokio::test]
async fn an_interceptor_sends_through_its_context() {
    let interceptor = Arc::new(Reenter::default());
    let (session, upstream) = connected(options(interceptor.clone())).await;
    assert!(interceptor.session.set(session.clone()).is_ok());
    let client = attach(&session, "c").await;
    upstream.push_from_remote(b"PING").unwrap();
    assert_eq!(next(&client).await, b"PING");
    assert_eq!(upstream.sent(), [b"embed-1:PONG"]);
}

struct Failing;

#[async_trait]
impl ByteInterceptor for Failing {
    async fn on_upstream(
        &self,
        context: &mut InterceptContext<'_>,
    ) -> Result<InterceptResult, BoxError> {
        if context.data == b"bad" {
            return Err("upfail".into());
        }
        Ok(InterceptResult::Pass)
    }

    async fn on_client(&self, _: &mut InterceptContext<'_>) -> Result<InterceptResult, BoxError> {
        Err("clifail".into())
    }
}

#[tokio::test]
async fn a_failing_interceptor_drops_the_unit_only() {
    let (session, upstream) = connected(options(Arc::new(Failing))).await;
    let client = attach(&session, "c").await;
    upstream.push_from_remote(b"bad").unwrap();
    upstream.push_from_remote(b"good").unwrap();
    assert_eq!(next(&client).await, b"good");
    let error = session.send_to_upstream(b"x").await.unwrap_err();
    assert_eq!(
        std::error::Error::source(&error).unwrap().to_string(),
        "clifail"
    );
    assert_eq!(session.lifecycle(), SessionLifecycle::Connected);
}

#[tokio::test]
async fn a_failed_flush_keeps_the_rest() {
    struct Once(AtomicUsize);

    #[async_trait]
    impl ByteInterceptor for Once {
        async fn on_upstream(
            &self,
            _: &mut InterceptContext<'_>,
        ) -> Result<InterceptResult, BoxError> {
            Ok(InterceptResult::Pass)
        }

        async fn on_client(
            &self,
            context: &mut InterceptContext<'_>,
        ) -> Result<InterceptResult, BoxError> {
            assert_eq!(context.client_id, Some("c"));
            match self.0.fetch_add(1, Ordering::Relaxed) {
                0 | 1 => Ok(InterceptResult::Defer),
                2 => Err("boom".into()),
                _ => Ok(InterceptResult::Pass),
            }
        }
    }

    let (session, upstream) = connected(options(Arc::new(Once(AtomicUsize::new(0))))).await;
    session.send_from_client("c", b"1").await.unwrap();
    session.send_from_client("c", b"2").await.unwrap();
    assert!(session.flush_deferred().await.is_err());
    session.flush_deferred().await.unwrap();
    assert_eq!(upstream.sent(), [b"2"]);
}

#[tokio::test]
async fn observers_see_everything() {
    let (session, upstream) = connected(SessionOptions::default()).await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let note = |log: &Arc<Mutex<Vec<String>>>| {
        let log = Arc::clone(log);
        move |line: String| log.lock().unwrap().push(line)
    };
    let write = note(&log);
    session.on_application_data(move |way, data| write(format!("{way:?} {data:?}")));
    let write = note(&log);
    session.on_client_data(move |data, id| write(format!("client {data:?} {id:?}")));
    let write = note(&log);
    session.on_wire(move |kind, data, detail| write(format!("{kind:?} {data:?} {detail}")));

    session.send_to_upstream(&[1]).await.unwrap();
    session.send_from_client("me", &[2]).await.unwrap();
    session
        .send_to_clients(&[3], &ClientFilter::default())
        .await
        .unwrap();
    session
        .send_to_clients(&[], &ClientFilter::default())
        .await
        .unwrap();
    session.raise_wire(WireEventKind::Diagnostic, &[4], "diag");
    assert_eq!(
        *log.lock().unwrap(),
        [
            "client [1] None",
            "client [2] Some(\"me\")",
            "UpstreamToApp [3]",
            "Diagnostic [4] diag",
        ]
    );

    // The host sees a unit from the upstream too, after the clients.
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    session.on_application_data(move |_, data| tell.send(data.to_vec()).unwrap());
    upstream.push_from_remote(b"OUT").unwrap();
    assert_eq!(soon(told.recv()).await.unwrap(), b"OUT");
}

#[tokio::test]
async fn phases_are_reported() {
    use SessionLifecycle::*;

    let session = Hub::new()
        .create_session(SessionOptions::default())
        .unwrap();
    assert_eq!(session.lifecycle(), Created);
    let phases = watch(&session);
    session.mark_negotiated().await.unwrap();
    assert_eq!(session.lifecycle(), Negotiated);
    let first = Arc::new(MemoryUpstream::new());
    session.connect_upstream(first.clone()).await.unwrap();
    session.mark_negotiated().await.unwrap();
    let _client = attach(&session, "watched").await;
    assert_eq!(session.lifecycle(), Connected);
    let second = Arc::new(MemoryUpstream::new());
    session.replace_upstream(second.clone()).await.unwrap();
    assert!(!first.is_connected());
    session.close().await.unwrap();
    session.close().await.unwrap();
    let phases = phases.lock().unwrap();
    let seen: Vec<_> = phases.iter().map(|(phase, _)| *phase).collect();
    let want = [
        Negotiated,
        Connecting,
        Connected,
        Negotiated,
        Connected,
        ClientAttached,
        Reconnecting,
        Connecting,
        Connected,
        Shutdown,
    ];
    assert_eq!(seen, want);
    assert_eq!(phases[5].1, "watched");
}

/// Fails to connect, or never gets there.
struct Boom {
    hang: bool,
}

#[async_trait]
impl UpstreamPipe for Boom {
    fn is_connected(&self) -> bool {
        false
    }

    async fn connect(&self) -> Result<(), BoxError> {
        if self.hang {
            std::future::pending::<()>().await;
        }
        Err("connect boom".into())
    }

    async fn disconnect(&self) -> Result<(), BoxError> {
        Ok(())
    }

    async fn send(&self, _: &[u8]) -> Result<(), BoxError> {
        Ok(())
    }

    async fn receive(&self) -> Result<Vec<u8>, BoxError> {
        Err("receive boom".into())
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_connection_changes_nothing() {
    let session = Hub::new()
        .create_session(SessionOptions::default())
        .unwrap();
    let boom = Arc::new(Boom { hang: false });
    let error = session.connect_upstream(boom.clone()).await.unwrap_err();
    assert_eq!(error.to_string(), "upstream connect failed");
    assert_eq!(session.lifecycle(), SessionLifecycle::Created);
    assert!(matches!(
        session.send_to_upstream(b"x").await,
        Err(EmbedError::NotConnected)
    ));

    let upstream = Arc::new(MemoryUpstream::new());
    session.connect_upstream(upstream.clone()).await.unwrap();
    let other = Arc::new(MemoryUpstream::new());
    let second = session.connect_upstream(other).await;
    assert!(matches!(second, Err(EmbedError::AlreadyConnected)));
    assert!(session.replace_upstream(boom).await.is_err());
    let hanging = Arc::new(Boom { hang: true });
    let error = session.replace_upstream(hanging.clone()).await.unwrap_err();
    assert_eq!(error.to_string(), "upstream connect timed out after 60s");
    let given_up = session.replace_upstream(hanging);
    assert!(tokio::time::timeout(Duration::from_secs(1), given_up)
        .await
        .is_err());
    assert_eq!(session.lifecycle(), SessionLifecycle::Connected);

    // The one it had is still in use, both ways.
    let client = attach(&session, "c").await;
    upstream.push_from_remote(b"still").unwrap();
    assert_eq!(next(&client).await, b"still");
    session.send_to_upstream(b"here").await.unwrap();
    assert_eq!(upstream.sent(), [b"here"]);
}

#[tokio::test]
async fn an_upstream_can_be_replaced() {
    let (session, first) = connected(SessionOptions::default()).await;
    let client = attach(&session, "c").await;
    let second = Arc::new(MemoryUpstream::new());
    session.replace_upstream(second.clone()).await.unwrap();
    assert!(first.push_from_remote(b"BEFORE").is_err());
    second.push_from_remote(b"AFTER").unwrap();
    assert_eq!(next(&client).await, b"AFTER");
    // By itself, too.
    session.replace_upstream(second.clone()).await.unwrap();
    second.push_from_remote(b"SAME").unwrap();
    assert_eq!(next(&client).await, b"SAME");

    // And where there is none.
    let session = Hub::new()
        .create_session(SessionOptions::default())
        .unwrap();
    session
        .replace_upstream(Arc::new(MemoryUpstream::new()))
        .await
        .unwrap();
    assert_eq!(session.lifecycle(), SessionLifecycle::Connected);
}

#[tokio::test]
async fn a_lost_upstream_is_noticed() {
    let (session, upstream) = connected(SessionOptions::default()).await;
    let client = attach(&session, "x").await;
    let reason = lost(&session);
    upstream.push_from_remote(b"last").unwrap();
    upstream.complete_remote();
    assert_eq!(reason.await, "");
    assert_eq!(session.lifecycle(), SessionLifecycle::UpstreamLost);
    assert_eq!(next(&client).await, b"last");
    assert!(client.is_attached());

    // Then another may be connected.
    let again = Arc::new(MemoryUpstream::new());
    session.connect_upstream(again.clone()).await.unwrap();
    again.push_from_remote(b"back").unwrap();
    assert_eq!(next(&client).await, b"back");
}

#[tokio::test]
async fn an_upstream_error_is_a_loss_with_a_reason() {
    struct Opens(Boom);

    #[async_trait]
    impl UpstreamPipe for Opens {
        fn is_connected(&self) -> bool {
            true
        }

        async fn connect(&self) -> Result<(), BoxError> {
            Ok(())
        }

        async fn disconnect(&self) -> Result<(), BoxError> {
            Err("disconnect boom".into())
        }

        async fn send(&self, _: &[u8]) -> Result<(), BoxError> {
            Err("send boom".into())
        }

        async fn receive(&self) -> Result<Vec<u8>, BoxError> {
            self.0.receive().await
        }
    }

    let session = Hub::new()
        .create_session(SessionOptions::default())
        .unwrap();
    let reason = lost(&session);
    let upstream = Arc::new(Opens(Boom { hang: false }));
    session.connect_upstream(upstream).await.unwrap();
    assert_eq!(reason.await, "receive boom");
    let error = session.send_to_upstream(b"x").await.unwrap_err();
    assert_eq!(error.to_string(), "upstream send failed");
    session.close().await.unwrap();
}

#[tokio::test]
async fn nothing_works_after_close() {
    let (session, upstream) = connected(SessionOptions::default()).await;
    session.close().await.unwrap();
    assert_eq!(session.lifecycle(), SessionLifecycle::Shutdown);
    assert!(upstream.push_from_remote(b"x").is_err());
    let upstream = Arc::new(MemoryUpstream::new());
    let everyone = ClientFilter::default();
    for result in [
        session.connect_upstream(upstream.clone()).await,
        session.replace_upstream(upstream).await,
        session.mark_negotiated().await,
        session
            .attach_client(ClientMetadata::new("c"))
            .await
            .map(drop),
        session.send_to_upstream(b"x").await,
        session.send_to_clients(b"x", &everyone).await,
        session.flush_deferred().await,
    ] {
        assert!(matches!(result, Err(EmbedError::Closed)), "{result:?}");
    }
    session.detach_client("c").await.unwrap();
}

#[tokio::test]
async fn an_abandoned_session_stops_reading() {
    let (session, upstream) = connected(SessionOptions::default()).await;
    let client = attach(&session, "c").await;
    upstream.push_from_remote(b"x").unwrap();
    assert_eq!(next(&client).await, b"x");
    let gone = Arc::downgrade(&upstream);
    drop((session, upstream));
    soon(async {
        while gone.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}
