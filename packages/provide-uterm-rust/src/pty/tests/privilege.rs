// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Running as another user. Changing users takes root, so as anyone else
//! these check that the child is refused rather than run as the server; as
//! root (a container) they check the identity it gets.

use serde_json::json;

use super::connector::{connector, screen_with};
use super::*;

fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// What a child reports about itself, or `None` when it was refused.
async fn as_user(config: Value, script: &str) -> Option<String> {
    let connector = connector(
        "/bin/sh",
        &["-c", &format!("{script}; echo END; exec cat")],
        config,
    );
    match connector.start().await {
        Ok(()) => {
            let screen = screen_with(&connector, "END").await;
            connector.stop().await;
            assert!(is_root(), "only root can switch users");
            Some(screen)
        }
        Err(err) => {
            assert!(!is_root(), "{err}");
            assert!(!connector.is_connected());
            None
        }
    }
}

#[tokio::test]
async fn a_child_becomes_the_user_or_does_not_run() {
    let nobody = SystemUsers.by_name("nobody").unwrap().unwrap();
    let seen = as_user(json!({"run_as": "nobody"}), "id -u; id -g; id -G").await;
    if let Some(seen) = seen {
        let mut ids = seen.lines();
        assert_eq!(ids.next(), Some(nobody.uid.to_string().as_str()));
        assert_eq!(ids.next(), Some(nobody.gid.to_string().as_str()));
        assert!(!ids.next().unwrap().split(' ').any(|gid| gid == "0"));
    }
}

/// The same uid is no exception: without root the groups cannot be set.
#[tokio::test]
async fn running_as_oneself_still_takes_root() {
    let uid = rustix::process::getuid().as_raw();
    if uid != 0 {
        assert_eq!(as_user(json!({"run_as_uid": uid}), "id -u").await, None);
    }
}

/// Real, effective, saved and filesystem ids, groups and capabilities.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn nothing_of_root_is_left() {
    let config = json!({"run_as_uid": 4242, "run_as_gid": 4343});
    let script = "grep -E '^(Uid|Gid|Groups|Cap...):' /proc/self/status";
    let Some(seen) = as_user(config, script).await else {
        return;
    };
    let field = |name: &str| {
        let line = seen.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap().split_whitespace().collect::<Vec<_>>()
    };
    assert_eq!(field("Uid:"), ["4242"; 4]);
    assert_eq!(field("Gid:"), ["4343"; 4]);
    assert_eq!(field("Groups:"), [""; 0]);
    for set in ["CapInh:", "CapPrm:", "CapEff:", "CapAmb:"] {
        assert_eq!(field(set), ["0000000000000000"], "{set}");
    }
}

/// The user's own supplementary groups survive the standard library's
/// attempt to empty them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn supplementary_groups_are_the_users() {
    // A user every Debian and Alpine image has, in more than one group.
    let groups = std::fs::read_to_string("/etc/group").unwrap();
    let member = groups.lines().find_map(|line| {
        let mut fields = line.split(':');
        let gid = fields.nth(2)?;
        let name = fields.next()?.split(',').next().filter(|n| !n.is_empty())?;
        let user = SystemUsers.by_name(name).ok()??;
        (user.uid != 0 && user.gid != 0 && gid != "0").then(|| (user, gid.to_owned()))
    });
    let Some((user, gid)) = member else { return };
    let seen = as_user(json!({"run_as": user.name}), "id -G").await;
    if let Some(seen) = seen {
        let mut groups = seen.lines().next().unwrap().split(' ');
        assert!(groups.any(|group| group == gid), "{seen}");
    }
}

/// The server's own identity is untouched by a spawn.
#[tokio::test]
async fn the_server_keeps_its_groups() {
    let before = rustix::process::getgroups().unwrap();
    as_user(json!({"run_as": "nobody"}), "true").await;
    assert_eq!(rustix::process::getgroups().unwrap(), before);
    assert_eq!(rustix::process::geteuid().is_root(), is_root());
}
