// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A store over files, for the tests of one.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use tempfile::TempDir;

use super::{definition, screen, SID};
use crate::capturestate::*;
use crate::hub::ManualClock;

pub(super) const NOW: f64 = 1_000_000.0;

/// A store in a directory that is not there yet.
pub(super) struct Fixture {
    pub(super) store: CaptureStateStore,
    pub(super) clock: Arc<ManualClock>,
    pub(super) dir: TempDir,
}

pub(super) fn fixture(persist: bool, keep_days: u32, lines: usize) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(NOW));
    let state = dir.path().join("state");
    let store = CaptureStateStore::new(state, persist, keep_days, lines, clock.clone());
    Fixture { store, clock, dir }
}

impl Fixture {
    pub(super) fn state(&self) -> std::path::PathBuf {
        self.dir.path().join("state")
    }

    /// Another store over the same files.
    pub(super) fn reopened(&self, keep_days: u32) -> CaptureStateStore {
        CaptureStateStore::new(self.state(), true, keep_days, 10, self.clock.clone())
    }

    pub(super) fn advance(&self, seconds: f64) {
        use crate::hub::Clock as _;
        self.clock.set_wall(self.clock.wall() + seconds);
    }

    /// A session that showed `text` and ended a second later.
    pub(super) fn ended(&self, id: &str, owner: Option<&str>, text: &str) {
        self.store.track(definition(id, owner), "i");
        let above = ["above".to_owned()];
        self.store.save_screen(id, screen(text), &above);
        self.advance(1.0);
        self.store.end(id);
    }

    pub(super) fn live(&self) -> std::path::PathBuf {
        self.store.path(RecordKind::Live, SID)
    }

    pub(super) fn previous(&self, id: &str) -> std::path::PathBuf {
        self.store.path(RecordKind::Previous, id)
    }

    pub(super) fn ids(&self) -> Vec<String> {
        ids(&self.store)
    }
}

pub(super) fn ids(store: &CaptureStateStore) -> Vec<String> {
    let listed = store.previous_sessions().into_iter();
    listed.map(|one| one.definition.session_id).collect()
}

pub(super) fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
