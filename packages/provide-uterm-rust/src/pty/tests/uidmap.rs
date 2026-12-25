// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `UidMap` over the system's real users; the golden corpus covers a fixed
//! database.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use super::*;

/// The user running the tests, let through even when that is root.
fn me() -> UserRecord {
    SystemUsers
        .by_uid(rustix::process::getuid().as_raw())
        .unwrap()
        .unwrap()
}

fn map(table: &[(&str, &str)]) -> UidMap {
    let table = table
        .iter()
        .map(|(key, spec)| ((*key).into(), (*spec).into()))
        .collect();
    UidMap::new(table, me().uid == 0)
}

fn run_as(spec: &str) -> ResolveOpts {
    ResolveOpts {
        run_as: Some(spec.into()),
        ..ResolveOpts::default()
    }
}

fn uid(uid: u32) -> ResolveOpts {
    ResolveOpts {
        run_as_uid: Some(uid),
        ..ResolveOpts::default()
    }
}

#[test]
fn every_way_of_naming_oneself() {
    let me = me();
    assert!(!me.shell.is_empty());
    let none = ResolveOpts::default();
    let id = me.uid.to_string();
    let pair = format!("{}:{}", me.uid, me.gid);
    for (table, username, opts) in [
        (vec![], me.name.as_str(), none.clone()),
        (vec![], "anything", uid(me.uid)),
        (vec![], "", uid(me.uid)),
        (vec![], "anything", run_as(&me.name)),
        (vec![], "anything", run_as(&id)),
        (vec![], "anything", run_as(&pair)),
        (vec![("app", me.name.as_str())], "app", none.clone()),
        (vec![("app", id.as_str())], "app", none.clone()),
        (vec![("app", pair.as_str())], "app", none.clone()),
        (vec![("*", me.name.as_str())], "anyone", none.clone()),
        // An empty entry is no entry.
        (vec![("app", ""), ("*", me.name.as_str())], "app", none),
        // The table would refuse; the uid is asked for by name.
        (vec![("app", "root")], "app", uid(me.uid)),
    ] {
        assert_eq!(map(&table).resolve(username, &opts).unwrap(), me);
    }
}

#[test]
fn failures() {
    let map = map(&[]);
    let resolve = |name: &str, opts: &ResolveOpts| map.resolve(name, opts);
    let none = ResolveOpts::default();
    assert_err(resolve("__no_such_user_xyzzy__", &none), "no such OS user");
    assert_err(
        resolve("a", &run_as("__no_such_user_xyzzy__")),
        "no such OS user",
    );
    assert_err(resolve("a", &run_as("no:no")), "invalid literal for int()");
    assert_err(
        resolve("a", &run_as("1000:no")),
        "invalid literal for int()",
    );
    assert_err(resolve("ali\0ce", &none), "null byte");
}

/// 2**32 is the uid Go takes for unprivileged and then truncates to root's.
#[test]
fn an_id_that_would_wrap_is_refused() {
    let map = UidMap::new(BTreeMap::new(), false);
    for spec in ["4294967296", "4294967295", "-1", "1000:4294967296"] {
        assert_err(map.resolve("a", &run_as(spec)), "not a valid uid or gid");
    }
}

#[test]
fn unknown_uids_get_a_synthetic_identity() {
    let map = UidMap::new(BTreeMap::new(), false);
    let user = map.resolve("", &uid(999_999_999)).unwrap();
    let want = ResolvedUser {
        uid: 999_999_999,
        gid: 999_999_999,
        home: "/".into(),
        shell: "/bin/sh".into(),
        name: "999999999".into(),
    };
    assert_eq!(user, want);
    let opts = ResolveOpts {
        run_as_gid: Some(4242),
        ..uid(999_999_999)
    };
    assert_eq!(map.resolve("", &opts).unwrap().gid, 4242);
}

#[test]
fn root_needs_permission() {
    let strict = UidMap::new([("app".into(), "root".into())].into(), false);
    for (username, opts) in [
        ("a", run_as("0:0")),
        ("a", run_as("0")),
        ("a", run_as("root")),
        ("a", uid(0)),
        ("root", ResolveOpts::default()),
        ("app", ResolveOpts::default()),
    ] {
        let refused = strict.resolve(username, &opts);
        assert!(matches!(refused, Err(UidMapError::Privileged { .. })));
    }
    let user = UidMap::new(BTreeMap::new(), true)
        .resolve("a", &run_as("0:0"))
        .unwrap();
    assert_eq!((user.uid, user.gid), (0, 0));
}

struct Wheel;

impl UserDatabase for Wheel {
    fn by_name(&self, _: &str) -> io::Result<Option<UserRecord>> {
        Err(io::ErrorKind::TimedOut.into())
    }

    fn by_uid(&self, uid: u32) -> io::Result<Option<UserRecord>> {
        Ok(Some(UserRecord {
            uid,
            gid: 0,
            home: "/".into(),
            shell: "/bin/sh".into(),
            name: "op".into(),
        }))
    }
}

/// The reference and Go check an explicit uid before looking its group up.
#[test]
fn a_primary_group_of_root_is_privileged() {
    let map = UidMap::with_database(BTreeMap::new(), false, Arc::new(Wheel));
    assert_err(map.resolve("a", &uid(1000)), "privileged 1000:0");
    assert_err(map.resolve("a", &ResolveOpts::default()), "lookup failed");
}

#[test]
fn nobody_and_overrides() {
    let nobody = SystemUsers.by_name("nobody").unwrap().unwrap();
    let map = UidMap::new(BTreeMap::new(), false);
    let user = map.resolve("nobody", &ResolveOpts::default()).unwrap();
    assert_eq!(user, nobody);
    let gid = ResolveOpts {
        run_as_gid: Some(4242),
        ..ResolveOpts::default()
    };
    assert_eq!(map.resolve("nobody", &gid).unwrap().gid, 4242);
}
