// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use super::*;
use crate::controlplane::memory::MemoryEngine;
use crate::controlplane::Config;
use crate::hub::ManualClock;

const NOW: f64 = 1_800_000_000.0;

fn person(subject: &str, role: Role) -> Principal {
    Principal::new(subject, [role])
}

fn key(name: &str) -> PublicKeyLine {
    PublicKeyLine {
        fingerprint: format!("SHA256:{name}"),
        text: format!("ssh-ed25519 {name}"),
        key_type: "ssh-ed25519".to_owned(),
    }
}

struct Lab {
    keys: Arc<SshKeys>,
    plane: Arc<MemoryEngine>,
    clock: Arc<ManualClock>,
}

impl Lab {
    fn new() -> Self {
        let plane = Arc::new(MemoryEngine::new(Config::default()));
        let clock = Arc::new(ManualClock::new(NOW));
        clock.set_step(0.0);
        let engine: Arc<dyn Engine> = Arc::<MemoryEngine>::clone(&plane);
        let keys = SshKeys::new(engine, 30, Arc::<ManualClock>::clone(&clock));
        Self {
            keys: Arc::new(keys),
            plane,
            clock,
        }
    }

    async fn one(&self, name: &str) -> SshKeyRecord {
        let found = self
            .keys
            .look_up_all([format!("SHA256:{name}")].into())
            .await;
        found.unwrap().into_values().next().unwrap()
    }
}

#[tokio::test]
async fn a_sign_in_is_written_down_once_a_minute_and_a_new_role_at_once() {
    let lab = Lab::new();
    let alice = person("alice", Role::Operator);
    let given = Given {
        subject_id: "alice".to_owned(),
        role: Role::Operator,
        expires_in_s: 3600,
    };
    lab.keys.add_own(&alice, key("own"), "own").await.unwrap();
    let root = person("root", Role::Admin);
    let added = lab.keys.add_for(&root, key("given"), "given", given).await;
    assert_eq!(added.unwrap().expires_at, Some(NOW + 3600.0));

    for (after, seen) in [
        (1.0, NOW + 1.0),
        (60.9, NOW + 1.0),
        (61.0, NOW + 61.0),
        (100.0, NOW + 61.0),
    ] {
        lab.clock.set_wall(NOW + after);
        lab.keys.signed_in(&alice).await.unwrap();
        let at = lab.one("own").await.last_seen_at;
        assert!((at - seen).abs() < 1e-3, "{after}: {}", at - NOW);
    }
    // One role after the other: the key of their own follows, the one that was
    // given is only ever lowered.
    for (role, own, given) in [
        (Role::Admin, "admin", "operator"),
        (Role::Viewer, "viewer", "viewer"),
        (Role::Admin, "admin", "viewer"),
    ] {
        lab.keys.signed_in(&person("alice", role)).await.unwrap();
        assert_eq!(lab.one("own").await.role, own);
        assert_eq!(lab.one("given").await.role, given);
    }
    // Whoever did not sign in as themselves changes nothing.
    let mut link = person("alice", Role::Viewer);
    link.tunnel_share = true;
    lab.keys.signed_in(&link).await.unwrap();
    assert_eq!(lab.one("own").await.role, "admin");
}

#[tokio::test]
async fn who_signed_in_is_remembered_for_so_many_people_only() {
    let lab = Lab::new();
    {
        let mut seen = lab.keys.seen();
        for number in 0..SEEN_MAX {
            let at = NOW + f64::from(u32::try_from(number).unwrap());
            seen.insert((None, format!("p{number}")), (Role::Viewer, at));
        }
    }
    lab.clock.set_wall(NOW + 1_000_000.0);
    let alice = person("alice", Role::Viewer);
    lab.keys.signed_in(&alice).await.unwrap();
    let seen = lab.keys.seen();
    assert_eq!(seen.len(), SEEN_MAX);
    assert!(!seen.contains_key(&(None, "p0".to_owned())));
    assert!(seen.contains_key(&(None, "p1".to_owned())));
    assert!(seen.contains_key(&(None, "alice".to_owned())));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_at_once_do_not_all_fit() {
    let lab = Lab::new();
    let adding = (0..40).map(|number| {
        let keys = Arc::clone(&lab.keys);
        let key = key(&format!("k{number}"));
        tokio::spawn(async move {
            let alice = person("alice", Role::Operator);
            keys.add_own(&alice, key, "laptop").await
        })
    });
    let mut added = 0;
    for one in adding.collect::<Vec<_>>() {
        match one.await.unwrap() {
            Ok(_) => added += 1,
            Err(error) => assert_eq!(error.to_string(), "at most 20 keys for one person"),
        }
    }
    assert_eq!(added, MAX_KEYS_PER_SUBJECT);
}

#[tokio::test]
async fn a_server_has_an_end() {
    let lab = Lab::new();
    let alice = person("alice", Role::Operator);
    let mut record = lab.keys.record(&alice, key("first"), "first");
    let mut tx = lab.plane.begin().unwrap();
    for number in 1..MAX_KEYS {
        record.fingerprint = format!("SHA256:n{number}");
        record.subject_id = format!("p{number}");
        tx.ssh_key_store().add_ssh_key(&record).unwrap();
    }
    tx.commit().unwrap();
    lab.keys.add_own(&alice, key("last"), "last").await.unwrap();
    let refused = lab.keys.add_own(&alice, key("over"), "over").await;
    let refused = refused.unwrap_err().to_string();
    assert_eq!(refused, "this server has no room for another key");
    // It is taken before it is too many.
    let refused = lab.keys.add_own(&alice, key("last"), "last").await;
    assert!(matches!(refused, Err(AddError::Taken)));
}

#[tokio::test]
async fn only_what_opens_something_counts_as_use() {
    let lab = Lab::new();
    let alice = person("alice", Role::Operator);
    let first = lab.keys.add_own(&alice, key("a"), "a").await.unwrap();
    assert_eq!(first.last_used_at, None);
    let found = lab.keys.look_up("SHA256:a", false).await.unwrap();
    assert_eq!(found, Ok(first));
    lab.clock.set_wall(NOW + 5.0);
    lab.keys.look_up("SHA256:a", true).await.unwrap().unwrap();
    assert_eq!(lab.one("a").await.last_used_at, Some(NOW + 5.0));
    // Idle from the very second on, and then its use is not written down.
    for (days, refused) in [(29.999, None), (30.0, Some(KeyRefusal::Idle))] {
        lab.clock.set_wall(NOW + days * 86_400.0);
        let found = lab.keys.look_up("SHA256:a", false).await.unwrap();
        assert_eq!(found.err().map(|(_, why)| why), refused);
    }
    let _ = lab.keys.look_up("SHA256:a", true).await.unwrap();
    assert_eq!(lab.one("a").await.last_used_at, Some(NOW + 5.0));
    let unknown = lab.keys.look_up("SHA256:b", true).await.unwrap();
    assert_eq!(unknown, Err((None, KeyRefusal::Unknown)));
}
