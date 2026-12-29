// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whatever is asked of the registry, and in whatever order, nothing runs that
//! is not listed, and no more is listed than allowed.

use std::collections::HashSet;

use proptest::prelude::*;

use super::*;

const LIMIT: usize = 3;

#[derive(Debug, Clone, Copy)]
enum Step {
    Create(bool),
    Start,
    Stop,
    Restart,
    Delete,
    Update,
}

fn steps() -> impl Strategy<Value = Vec<(u8, Step, bool)>> {
    let step = prop_oneof![
        any::<bool>().prop_map(Step::Create),
        Just(Step::Start),
        Just(Step::Stop),
        Just(Step::Restart),
        Just(Step::Delete),
        Just(Step::Update),
    ];
    // Whose session, what to do, and whether to wait for it.
    proptest::collection::vec((0..5_u8, step, any::<bool>()), 1..40)
}

async fn take(sessions: HostedSessions, id: String, step: Step) {
    let id = id.as_str();
    // Which steps are refused is not what this is about.
    let _ = match step {
        Step::Create(auto_start) => {
            let payload = json!({"session_id": id, "auto_start": auto_start});
            sessions.create(object(payload)).await.map(drop)
        }
        Step::Start => sessions.start(id).await.map(drop),
        Step::Stop => sessions.stop(id).await.map(drop),
        Step::Restart => sessions.restart(id).await.map(drop),
        Step::Delete => sessions.delete(id).await,
        Step::Update => {
            let changes = json!({"connector_config": {"cols": 90}, "input_mode": "hijack"});
            sessions.update(id, object(changes)).await.map(drop)
        }
    };
}

async fn run(steps: Vec<(u8, Step, bool)>) {
    let behaviour = Arc::new(Behaviour::default());
    let mut config = config();
    config.server.max_sessions = i64::try_from(LIMIT).ok();
    let setup = Setup {
        build: Some(faked(&behaviour)),
        ..Setup::default()
    };
    let rig = rig_with(&config, setup);
    let mut going = Vec::new();
    for (id, step, wait) in steps {
        let task = tokio::spawn(take(rig.sessions.clone(), format!("s{id}"), step));
        if wait {
            within(task).await.expect("no panic");
        } else {
            going.push(task);
        }
        assert!(rig.sessions.count().await <= LIMIT);
    }
    for task in going {
        within(task).await.expect("no panic");
    }
    // What is started answers before it is up.
    for item in rig.sessions.list().await {
        let tried = rig.tried(&item.status.session_id).await;
        tried.expect("there");
    }
    let listed = rig.sessions.list().await;
    let ids: HashSet<_> = listed.iter().map(|s| &s.status.session_id).collect();
    assert_eq!(ids.len(), listed.len());
    let connected = listed.iter().filter(|s| s.status.connected).count();
    assert_eq!(connected, behaviour.live.load(Ordering::SeqCst));
    for item in &listed {
        let running = item.status.lifecycle_state == SessionLifecycle::Running;
        assert_eq!(running, item.status.connected);
        rig.sessions
            .delete(&item.status.session_id)
            .await
            .expect("deleted");
    }
    assert_eq!(rig.sessions.count().await, 0);
    assert_eq!(behaviour.live.load(Ordering::SeqCst), 0, "nothing is left");
    assert!(lock(&rig.sessions.inner.sessions).reserved.is_empty());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn nothing_runs_that_is_not_listed(steps in steps()) {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(run(steps));
    }
}
