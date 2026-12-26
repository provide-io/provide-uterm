// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session whose other side is not there yet is tried again, and what may
//! happen meanwhile. Reference `HostedSessionRuntime._run`.

use proptest::prelude::*;
use tokio::net::TcpSocket;
use tokio::time::Instant;

use super::link::{attached, linked, reference};
use super::*;

/// Longer than any wait between two tries, several times over.
const LONG: Duration = Duration::from_secs(60);

/// The waits between the tries, as they were made.
fn waits(behaviour: &Behaviour) -> Vec<Duration> {
    let tries = lock(&behaviour.tries).clone();
    let pairs = tries.iter().zip(tries.iter().skip(1));
    pairs.map(|(one, next)| *next - *one).collect()
}

fn unreachable() -> Arc<Behaviour> {
    let behaviour = Arc::new(Behaviour::default());
    behaviour.away.store(true, Ordering::SeqCst);
    behaviour
}

/// A session that was started in vain and waits for its next try.
async fn waiting(behaviour: &Arc<Behaviour>) -> Rig {
    let rig = fake_rig(behaviour);
    rig.create(json!({"session_id": "a"})).await;
    let status = rig.sessions.start("a").await.expect("an answer");
    assert_eq!(status.lifecycle_state, SessionLifecycle::Error);
    assert_eq!(
        status.last_error.as_deref(),
        Some("Failed to connect to elsewhere:23: timed out after 0ns")
    );
    assert!(!status.connected && status.stopped_at.is_none());
    rig
}

fn built(behaviour: &Behaviour) -> usize {
    behaviour.built.load(Ordering::SeqCst)
}

/// Time is paused in most of these: it moves on once nothing else is left to
/// do.
#[tokio::test(start_paused = true)]
async fn it_is_tried_again_ever_less_often() {
    let behaviour = unreachable();
    let _rig = waiting(&behaviour).await;
    eventually_paused(|| built(&behaviour) == 8).await;
    let wanted = [250, 500, 1000, 2000, 5000, 5000, 5000].map(Duration::from_millis);
    let waits = waits(&behaviour);
    for (wait, wanted) in waits.iter().zip(wanted) {
        // The timer's own resolution is a millisecond.
        assert!(
            *wait >= wanted && *wait < wanted + Duration::from_millis(10),
            "{waits:?}"
        );
    }
    assert_eq!(waits.len(), wanted.len());
}

#[tokio::test(start_paused = true)]
async fn it_runs_once_its_other_side_is_there() {
    let behaviour = unreachable();
    let rig = waiting(&behaviour).await;
    behaviour.away.store(false, Ordering::SeqCst);
    let up = rig.settles("a", SessionLifecycle::Running).await;
    assert_eq!(wire(&up), reference("recovered"));
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), 2, "and is left alone from then on");
    // A later start in vain waits as short a time as the first did.
    rig.sessions.stop("a").await.expect("stopped");
    behaviour.away.store(true, Ordering::SeqCst);
    lock(&behaviour.tries).clear();
    rig.sessions.start("a").await.expect("an answer");
    eventually_paused(|| built(&behaviour) == 4).await;
    assert!(waits(&behaviour)[0] < Duration::from_millis(300));
}

/// What it says meanwhile: that it is tried, and still why it was not up.
#[tokio::test(start_paused = true)]
async fn it_says_that_it_is_tried() {
    let dial = Arc::new(tokio::sync::Semaphore::new(1));
    let behaviour = Arc::new(Behaviour {
        dial: Some(Arc::clone(&dial)),
        ..Behaviour::default()
    });
    behaviour.away.store(true, Ordering::SeqCst);
    let rig = waiting(&behaviour).await;
    let tried = rig.settles("a", SessionLifecycle::Starting).await;
    let mut wanted = reference("reconnecting");
    wanted["last_error"] = "Failed to connect to elsewhere:23: timed out after 0ns".into();
    assert_eq!(wire(&tried), wanted);
    // To start it now changes nothing: it is being started.
    let sessions = rig.sessions.clone();
    let start = tokio::spawn(async move { sessions.start("a").await });
    behaviour.away.store(false, Ordering::SeqCst);
    dial.add_permits(1);
    let started = start.await.expect("a task").expect("an answer");
    assert_eq!(wire(&started), reference("recovered"));
    assert_eq!(built(&behaviour), 2);
}

/// Nor does it while it waits: it is tried when its time has come.
#[tokio::test(start_paused = true)]
async fn it_is_not_tried_twice_at_once() {
    let behaviour = unreachable();
    let rig = waiting(&behaviour).await;
    for _ in 0..5 {
        let status = rig.sessions.start("a").await.expect("an answer");
        assert_eq!(status.lifecycle_state, SessionLifecycle::Error);
    }
    assert_eq!(built(&behaviour), 1);
    eventually_paused(|| built(&behaviour) == 4).await;
    let waits = waits(&behaviour);
    assert!(waits[2] >= Duration::from_secs(1), "{waits:?}");
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_wait() {
    let behaviour = unreachable();
    let rig = waiting(&behaviour).await;
    let stopped = rig.sessions.stop("a").await.expect("stopped");
    assert_eq!(stopped.lifecycle_state, SessionLifecycle::Stopped);
    assert!(stopped.last_error.is_some() && stopped.stopped_at.is_some());
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), 1);
    // Whoever starts it again does so at once.
    behaviour.away.store(false, Ordering::SeqCst);
    let started = rig.sessions.start("a").await.expect("started");
    assert_eq!(wire(&started), reference("recovered"));
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_a_later_try() {
    let dial = Arc::new(tokio::sync::Semaphore::new(1));
    let behaviour = Arc::new(Behaviour {
        dial: Some(dial),
        ..Behaviour::default()
    });
    behaviour.away.store(true, Ordering::SeqCst);
    let rig = waiting(&behaviour).await;
    rig.settles("a", SessionLifecycle::Starting).await;
    let stopped = within(rig.sessions.stop("a")).await.expect("stopped");
    assert_eq!(stopped.lifecycle_state, SessionLifecycle::Stopped);
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), 2);
}

/// A start asked for before the stop, and that waited behind the first, is
/// stopped as well.
#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_starts_before_it() {
    let behaviour = Arc::new(Behaviour {
        dial: Some(Arc::new(tokio::sync::Semaphore::new(0))),
        ..Behaviour::default()
    });
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    let starts = [0, 1, 2].map(|_| {
        let sessions = rig.sessions.clone();
        tokio::spawn(async move { sessions.start("a").await })
    });
    eventually("dialing", || built(&behaviour) == 1).await;
    within(rig.sessions.stop("a")).await.expect("stopped");
    for start in starts {
        let start = within(start).await.expect("a task").expect("an answer");
        assert_eq!(start.lifecycle_state, SessionLifecycle::Stopped);
    }
    assert_eq!(built(&behaviour), 1);
}

/// The next session of its name has nothing to do with it.
#[tokio::test(start_paused = true)]
async fn a_delete_ends_the_wait() {
    let behaviour = unreachable();
    let rig = waiting(&behaviour).await;
    rig.sessions.delete("a").await.expect("deleted");
    let next = rig.create(json!({"session_id": "a"})).await;
    assert_eq!(wire(&next), reference("initial"));
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), 1);
    assert_eq!(wire(&rig.status("a").await), reference("initial"));
}

#[tokio::test(start_paused = true)]
async fn a_restart_does_not_wait() {
    let behaviour = unreachable();
    let rig = waiting(&behaviour).await;
    let before = Instant::now();
    let status = rig.sessions.restart("a").await.expect("an answer");
    assert_eq!(status.lifecycle_state, SessionLifecycle::Error);
    assert_eq!((built(&behaviour), before.elapsed()), (2, Duration::ZERO));
    // One wait goes on, not two, and it is the first again.
    eventually_paused(|| built(&behaviour) == 4).await;
    let waits = waits(&behaviour);
    assert!(waits[1] < Duration::from_millis(300), "{waits:?}");
    assert!(waits[2] >= Duration::from_millis(500), "{waits:?}");
}

#[tokio::test(start_paused = true)]
async fn a_shutdown_ends_the_wait() {
    let behaviour = unreachable();
    let rig = waiting(&behaviour).await;
    rig.sessions.shutdown().await;
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), 1);
}

/// A server that is dropped without a word leaves nobody trying.
#[tokio::test(start_paused = true)]
async fn the_wait_does_not_keep_the_sessions() {
    let behaviour = unreachable();
    let rig = waiting(&behaviour).await;
    drop(rig);
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), 1);
}

/// Each try is made of what the session then is.
#[tokio::test(start_paused = true)]
async fn a_change_counts_for_the_next_try() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (noted, tries) = (Arc::clone(&seen), AtomicUsize::new(0));
    let behaviour = Arc::new(Behaviour::default());
    let (up, away) = (faked(&behaviour), faked(&unreachable()));
    let build: BuildFn = Arc::new(move |definition, settings| {
        let mode = definition.input_mode.as_str();
        lock(&noted).push((settings.get("cols").cloned(), mode.to_owned()));
        let first = tries.fetch_add(1, Ordering::SeqCst) == 0;
        (if first { &away } else { &up })(definition, settings)
    });
    let setup = Setup {
        build: Some(build),
        ..Setup::default()
    };
    let rig = rig_with(&config(), setup);
    rig.create(json!({"session_id": "a"})).await;
    rig.sessions.start("a").await.expect("an answer");
    let changes = json!({"connector_config": {"cols": 100}, "input_mode": "hijack"});
    let status = rig.sessions.update("a", object(changes)).await;
    let status = status.expect("changed");
    assert_eq!(status.lifecycle_state, SessionLifecycle::Error);
    assert!(!status.config_pending_restart, "nothing runs with the old");
    let up = rig.settles("a", SessionLifecycle::Running).await;
    assert!(!up.config_pending_restart);
    let wanted = [
        (None, "open".to_owned()),
        (Some(json!(100)), "hijack".to_owned()),
    ];
    assert_eq!(*lock(&seen), wanted);
}

/// What it asks for will not get better by waiting.
#[tokio::test(start_paused = true)]
async fn a_configuration_nobody_takes_is_not_tried_again() {
    let behaviour = Arc::new(Behaviour::default());
    *lock(&behaviour.fail) = Some("nonsense".to_owned());
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    let status = rig.sessions.start("a").await.expect("an answer");
    assert_eq!(status.lifecycle_state, SessionLifecycle::Stopped);
    assert_eq!(status.last_error.as_deref(), Some("nonsense"));
    assert!(status.stopped_at.is_some());
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), 1);
}

/// One that starts with the server and is not there yet is no reason to wait.
#[tokio::test(start_paused = true)]
async fn the_server_does_not_wait_for_it() {
    let behaviour = unreachable();
    let rig = fake_rig(&behaviour);
    let made = rig.create(json!({"session_id": "a", "auto_start": true}));
    assert_eq!(made.await.lifecycle_state, SessionLifecycle::Error);
    rig.sessions.start_auto_start().await;
    assert!(!rig.sessions.workers_attached());
    assert_eq!(built(&behaviour), 1, "it was being tried already");
}

/// The port is there, and nobody listens at it yet.
#[tokio::test]
async fn a_host_that_comes_late_is_reached() {
    let rig = rig();
    let hub = linked(&rig).await;
    let socket = TcpSocket::new_v4().expect("a socket");
    socket
        .bind("127.0.0.1:0".parse().expect("an address"))
        .expect("bound");
    let port = socket.local_addr().expect("an address").port();
    rig.create(json!({
        "session_id": "a", "connector_type": "telnet",
        "connector_config": {"host": "127.0.0.1", "port": port},
    }))
    .await;
    let status = rig.sessions.start("a").await.expect("an answer");
    assert_eq!(status.lifecycle_state, SessionLifecycle::Error);
    let error = status.last_error.expect("a reason");
    assert_eq!(error, format!("Failed to connect to 127.0.0.1:{port}"));
    let none = tokio::time::timeout(Duration::from_millis(50), hub.accept()).await;
    assert!(none.is_err(), "there is no worker of it yet");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let listener = socket.listen(1).expect("listening");
    let (mut peer, _) = within(listener.accept()).await.expect("reached");
    peer.write_all(b"here at last").await.expect("sent");
    let up = rig.settles("a", SessionLifecycle::Running).await;
    assert_eq!(wire(&up), reference("recovered"));
    let mut worker = attached(&hub).await;
    worker.hello().await;
    rig.shows("a", "here at last").await;
    // When it goes, that is the end.
    drop(peer);
    let ended = rig.settles("a", SessionLifecycle::Stopped).await;
    assert_eq!(wire(&ended), reference("upstream_ended"));
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Start,
    Stop,
    Restart,
    Come,
    Go,
    Pass(u16),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        3 => Just(Step::Start),
        1 => Just(Step::Stop),
        1 => Just(Step::Restart),
        1 => Just(Step::Come),
        1 => Just(Step::Go),
        3 => (0..6000_u16).prop_map(Step::Pass),
    ];
    proptest::collection::vec(step, 1..30)
}

async fn run(steps: Vec<Step>) {
    let behaviour = unreachable();
    let rig = fake_rig(&behaviour);
    rig.create(json!({"session_id": "a"})).await;
    let mut asked = Vec::new();
    for step in steps {
        let sessions = rig.sessions.clone();
        match step {
            Step::Start => asked.push(tokio::spawn(async move { sessions.start("a").await })),
            Step::Stop => asked.push(tokio::spawn(async move { sessions.stop("a").await })),
            Step::Restart => asked.push(tokio::spawn(async move { sessions.restart("a").await })),
            Step::Come => behaviour.away.store(false, Ordering::SeqCst),
            Step::Go => behaviour.away.store(true, Ordering::SeqCst),
            Step::Pass(ms) => tokio::time::sleep(Duration::from_millis(ms.into())).await,
        }
    }
    for task in asked {
        task.await.expect("no panic").expect("an answer");
    }
    rig.sessions.stop("a").await.expect("stopped");
    let tries = built(&behaviour);
    tokio::time::sleep(LONG).await;
    assert_eq!(built(&behaviour), tries, "nobody tries any more");
    assert_eq!(behaviour.live.load(Ordering::SeqCst), 0);
    assert_eq!(
        rig.status("a").await.lifecycle_state,
        SessionLifecycle::Stopped
    );
    // There are never two at once, so one is always over before the next.
    assert!(behaviour.most.load(Ordering::SeqCst) <= 1);
    behaviour.away.store(false, Ordering::SeqCst);
    assert!(rig.sessions.start("a").await.expect("started").connected);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn there_is_one_try_at_a_time_and_none_after_a_stop(steps in steps()) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .expect("a runtime")
            .block_on(run(steps));
    }
}
