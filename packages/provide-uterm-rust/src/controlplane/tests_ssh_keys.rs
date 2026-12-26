// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The store of SSH keys, the same in both backends.

use super::tests::{commit, each_engine};
use super::*;

fn key(fingerprint: &str, tenant: Option<&str>, subject: &str, created_at: f64) -> SshKeyRecord {
    SshKeyRecord {
        fingerprint: fingerprint.to_owned(),
        public_key: format!("ssh-ed25519 {fingerprint}"),
        key_type: "ssh-ed25519".to_owned(),
        name: "laptop".to_owned(),
        subject_id: subject.to_owned(),
        tenant_id: tenant.map(str::to_owned),
        role: "operator".to_owned(),
        created_at,
        created_by: subject.to_owned(),
        last_seen_at: created_at,
        last_used_at: None,
        expires_at: None,
    }
}

#[test]
fn a_key_is_stored_once_and_only_its_role_and_times_change() {
    each_engine(|engine| {
        let first = key("SHA256:a", Some("acme"), "alice", 1.5);
        commit(engine, |tx| {
            let keys = tx.ssh_key_store();
            assert!(!keys.update_ssh_key(&first).unwrap());
            assert!(!keys.delete_ssh_key("SHA256:a").unwrap());
            assert_eq!(keys.get_ssh_key("SHA256:a").unwrap(), None);
            assert!(keys.add_ssh_key(&first).unwrap());
            let taken = key("SHA256:a", None, "mallory", 9.0);
            assert!(!keys.add_ssh_key(&taken).unwrap());
            assert_eq!(keys.count_ssh_keys().unwrap(), 1);
        });
        let changed = SshKeyRecord {
            role: "viewer".to_owned(),
            last_seen_at: 20.25,
            last_used_at: Some(30.5),
            ..first.clone()
        };
        commit(engine, |tx| {
            let keys = tx.ssh_key_store();
            assert_eq!(keys.get_ssh_key("SHA256:a").unwrap(), Some(first.clone()));
            let other = SshKeyRecord {
                public_key: "ssh-rsa b".to_owned(),
                key_type: "ssh-rsa".to_owned(),
                name: "other".to_owned(),
                subject_id: "mallory".to_owned(),
                tenant_id: None,
                created_at: 5.0,
                created_by: "mallory".to_owned(),
                expires_at: Some(6.0),
                ..changed.clone()
            };
            assert!(keys.update_ssh_key(&other).unwrap());
        });
        commit(engine, |tx| {
            let keys = tx.ssh_key_store();
            assert_eq!(keys.get_ssh_key("SHA256:a").unwrap(), Some(changed));
            assert!(keys.delete_ssh_key("SHA256:a").unwrap());
            assert_eq!(keys.count_ssh_keys().unwrap(), 0);
        });
    });
}

#[test]
fn keys_are_listed_by_tenant_and_person_the_oldest_first() {
    each_engine(|engine| {
        commit(engine, |tx| {
            for (fingerprint, tenant, subject, created_at) in [
                ("b", Some("acme"), "alice", 2.0),
                ("a", Some("acme"), "alice", 2.0),
                ("c", Some("acme"), "bob", 1.0),
                ("d", None, "alice", 3.0),
                ("e", Some("other"), "alice", 4.0),
            ] {
                let key = key(fingerprint, tenant, subject, created_at);
                assert!(tx.ssh_key_store().add_ssh_key(&key).unwrap());
            }
        });
        commit(engine, |tx| {
            let mut found = |tenant, subject| {
                let keys = tx.ssh_key_store().list_ssh_keys(tenant, subject).unwrap();
                let names: Vec<_> = keys.into_iter().map(|key| key.fingerprint).collect();
                names.join(" ")
            };
            assert_eq!(found(Some("acme"), None), "c a b");
            assert_eq!(found(Some("acme"), Some("alice")), "a b");
            assert_eq!(found(Some("acme"), Some("carol")), "");
            assert_eq!(found(None, None), "d");
            assert_eq!(found(None, Some("alice")), "d");
            assert_eq!(found(Some(""), None), "");
        });
    });
}

#[test]
fn a_key_does_not_grow_too_old_for_the_store() {
    each_engine(|engine| {
        let old = SshKeyRecord {
            expires_at: Some(2.0),
            ..key("SHA256:a", None, "alice", 1.0)
        };
        commit(engine, |tx| tx.ssh_key_store().add_ssh_key(&old).unwrap());
        assert_eq!(engine.reap(1e9, 1).unwrap(), 0);
        commit(engine, |tx| {
            assert_eq!(tx.ssh_key_store().count_ssh_keys().unwrap(), 1);
        });
    });
}

#[test]
fn a_key_that_is_out_of_bounds_is_refused() {
    let good = key("SHA256:a", None, "alice", 1.0);
    let long = "x".repeat(limits::MAX_TEXT_BYTES);
    let bad = [
        ("fingerprint", key("", None, "alice", 1.0)),
        ("public_key", {
            let public_key = long.clone();
            SshKeyRecord {
                public_key,
                ..good.clone()
            }
        }),
        ("created_at", key("SHA256:a", None, "alice", f64::NAN)),
        ("tenant_id", key("SHA256:a", Some(&long), "alice", 1.0)),
        ("subject_id", key("SHA256:a", None, &long, 1.0)),
        ("expires_at", {
            let expires_at = Some(f64::INFINITY);
            SshKeyRecord {
                expires_at,
                ..good.clone()
            }
        }),
        ("last_used_at", {
            let last_used_at = Some(f64::NAN);
            SshKeyRecord {
                last_used_at,
                ..good.clone()
            }
        }),
    ];
    each_engine(|engine| {
        commit(engine, |tx| {
            let keys = tx.ssh_key_store();
            assert!(keys.add_ssh_key(&good).unwrap());
            for (field, record) in &bad {
                for result in [keys.add_ssh_key(record), keys.update_ssh_key(record)] {
                    let error = result.unwrap_err().to_string();
                    assert!(error.contains(field), "{field}: {error}");
                }
            }
        });
    });
}

/// Two that change the same key at once: the second is told so.
#[test]
fn a_key_that_somebody_else_changed_is_a_conflict() {
    let engine = bootstrap::new(Config::default());
    let old = key("SHA256:a", None, "alice", 1.0);
    let add = |record: &SshKeyRecord| {
        commit(engine.as_ref(), |tx| {
            tx.ssh_key_store().add_ssh_key(record).unwrap()
        })
    };
    add(&old);
    let mut slow = engine.begin().unwrap();
    slow.ssh_key_store().delete_ssh_key("SHA256:a").unwrap();
    add(&key("SHA256:b", None, "alice", 2.0));
    let seen = SshKeyRecord {
        last_seen_at: 5.0,
        ..old
    };
    commit(engine.as_ref(), |tx| {
        assert!(tx.ssh_key_store().update_ssh_key(&seen).unwrap());
    });
    assert!(slow.commit().unwrap_err().is_conflict());
    commit(engine.as_ref(), |tx| {
        assert_eq!(tx.ssh_key_store().count_ssh_keys().unwrap(), 2);
    });
}
