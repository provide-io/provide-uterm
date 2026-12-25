// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Connector configurations and user specs: no panic, and no spelling of a
//! user that reaches root without permission. Nothing is started.

#![no_main]

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use provide_uterm::pty::{
    CaptureConnector, PtyConnector, ResolveOpts, UidMap, UserDatabase, UserRecord,
};
use serde_json::{Map, Value};

struct Nobody;

impl UserDatabase for Nobody {
    fn by_name(&self, _: &str) -> io::Result<Option<UserRecord>> {
        Ok(None)
    }

    fn by_uid(&self, _: u32) -> io::Result<Option<UserRecord>> {
        Ok(None)
    }
}

fuzz_target!(|input: (&str, &str)| {
    let (config, run_as) = input;
    if let Ok(config) = serde_json::from_str::<Map<String, Value>>(config) {
        if let Ok(connector) = PtyConnector::new("s", "d", config.clone()) {
            assert!(connector.snapshot().contains_key("screen"));
        }
        if let Ok(connector) = CaptureConnector::new("s", "d", config) {
            assert!(connector.size().cols() > 0);
        }
    }
    let opts = ResolveOpts {
        run_as: Some(run_as.into()),
        ..ResolveOpts::default()
    };
    let map = UidMap::with_database(BTreeMap::new(), false, Arc::new(Nobody));
    if let Ok(user) = map.resolve("app", &opts) {
        assert!(user.uid != 0 && user.gid != 0);
    }
});
