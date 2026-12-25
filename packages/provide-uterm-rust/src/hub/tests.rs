// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the suites under `tests/` cannot reach from outside.

use std::sync::Arc;

use super::approvals::InMemoryApprovalStore;
use super::clock::ManualClock;
use super::models::WorkerTermState;
use super::reservation::{Deadline, Reservation, SlotKind, Step};
use super::termhub::{TermHub, TermHubConfig};

fn hub() -> TermHub {
    let hub = TermHub::new(TermHubConfig::default()).unwrap();
    join(&hub);
    hub
}

/// The worker connects anew, with a state of its own.
fn join(hub: &TermHub) {
    let mut state = hub.registry.lock();
    state
        .workers
        .insert("w1".to_owned(), WorkerTermState::new(0.0));
}

async fn reserve(hub: &TermHub) -> Reservation {
    let hold = |_: &mut _, _| Step::Hold(SlotKind::Input, ());
    let reserved = hub.transition("w1", Deadline::operation(), hold).await;
    reserved.unwrap().1.unwrap()
}

/// A worker that reconnects while its predecessor was reserved is another
/// one: the old reservation neither counts for it nor frees it.
#[tokio::test]
async fn a_reservation_is_for_the_state_it_was_made_on() {
    let hub = hub();
    let reserved = |hub: &TermHub| hub.registry.lock().workers["w1"].slot.is_some();
    let old = reserve(&hub).await;
    assert!(old.is_current(&hub.registry.lock()));
    join(&hub);
    assert!(!old.is_current(&hub.registry.lock()));
    let new = reserve(&hub).await;
    assert!(!old.is_current(&hub.registry.lock()));
    assert!(new.is_current(&hub.registry.lock()));
    drop(old);
    assert!(reserved(&hub));
    drop(new);
    assert!(!reserved(&hub));
}

/// Held commands may be anything somebody typed.
#[test]
fn debug_output_names_the_store_and_nothing_in_it() {
    let store = InMemoryApprovalStore::new(Arc::new(ManualClock::new(0.0)));
    assert_eq!(format!("{store:?}"), "InMemoryApprovalStore { .. }");
}
