// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's security corpus: whom a child may run as.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use serde_json::json;

use super::*;

/// The corpus's users.
pub(super) struct Passwd(pub(super) Map<String, Value>);

impl Passwd {
    fn find(&self, found: impl Fn(&str, &Value) -> bool) -> Option<UserRecord> {
        let (name, row) = self.0.iter().find(|(name, row)| found(name, row))?;
        let id = |key: &str| u32::try_from(row[key].as_u64().unwrap()).unwrap();
        Some(UserRecord {
            uid: id("uid"),
            gid: id("gid"),
            home: format!("/home/{name}"),
            shell: "/bin/sh".into(),
            name: name.clone(),
        })
    }
}

impl UserDatabase for Passwd {
    fn by_name(&self, name: &str) -> io::Result<Option<UserRecord>> {
        Ok(self.find(|listed, _| listed == name))
    }

    fn by_uid(&self, uid: u32) -> io::Result<Option<UserRecord>> {
        Ok(self.find(|_, row| row["uid"] == uid))
    }
}

/// Runs `config` up to where a child would be started, and compares the user
/// it would run as, or the refusal, to `row`.
async fn check(golden: &Value, row: &Value, config: &Value, allow_root: bool) {
    let users = Arc::new(Passwd(object(golden["passwd"].clone())));
    let map = UidMap::with_database(BTreeMap::new(), allow_root, users);
    let mut config = object(config.clone());
    config.insert("command".into(), "/bin/sh".into());
    let resolved = match PtyConnector::new("s", "S", config) {
        Ok(connector) => connector.with_uid_map(map).resolve_user().await,
        Err(err) => Err(err),
    };
    let (user, error) = match resolved {
        Ok(user) => {
            let user =
                user.map(|user| json!({"uid": user.uid, "gid": user.gid, "name": user.name}));
            (json!(user), Value::Null)
        }
        Err(err) => (Value::Null, json!(err.to_string())),
    };
    assert_eq!(error, row["error"], "{}", row["name"]);
    assert_eq!(user, row["user"], "{}", row["name"]);
}

#[tokio::test]
async fn nobody_becomes_root_by_the_back_door() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_platform_golden.json"
    );
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for (section, arguments, count) in [("uid_map", "arguments", 21), ("pty_spawn", "config", 7)] {
        let rows = golden[section].as_array().unwrap();
        assert_eq!(rows.len(), count, "{section}");
        for row in rows {
            let allow_root = row["allow_root"] == true;
            check(&golden, row, &row[arguments], allow_root).await;
        }
    }
}
