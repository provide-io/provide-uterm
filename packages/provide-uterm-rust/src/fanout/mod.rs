// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `fanout` — one command to many sessions at once.
//!
//! Port of the Go `fanout` package and of the Python
//! `provide.uterm.server.bridge.fanout`. A [`FanOutGroup`] names the sessions;
//! the [`FanOutController`] keeps the groups, asks the [`FanOutAuthorizer`]
//! about the caller and every member right before each dispatch, sends the
//! command, collects what each session answers and flags the ones whose
//! answer differs ([`compute_divergence`]).
//!
//! # Approvals
//!
//! A [`FanOutPolicyGate`] may hold a command for a second person. The request
//! waits in the hub's approval store, marked `is_fanout`; the hub's own
//! `resolve_approval` answers `None` for it, and
//! [`FanOutController::resolve_approval`] decides it. Everything is authorized
//! and judged again on release. The Go port has neither the gate nor the approvals.
//!
//! # Differences from the reference
//!
//! - Output is collected from the event bus, so it is redacted like any other
//!   event; the reference reads a private raw stream.
//! - An approved command is still refused if the policy has come to forbid it.
//! - A failing policy gate refuses the command in
//!   [`FanOutResult::error`]; the reference answers a 500.
//! - The limits below are new: [`MAX_GROUPS`], [`MAX_GRANTS`],
//!   [`MAX_COLLECT_MS`] and [`MAX_COMPARED_CHARS`].

mod approvals;
mod collector;
mod controller;
mod dispatch;
mod divergence;
mod models;
mod store;

pub use approvals::{FanOutPolicyGate, FanOutResolution, APPROVAL_TIMEOUT_S};
pub use collector::{Capture, Collected, MAX_COLLECT_MS, MAX_OUTPUT_BYTES};
pub use controller::{
    FanOutAuthorizer, FanOutController, FanOutControllerConfig, FanOutHub, GroupRejected,
    DEFAULT_MAX_GROUP_SIZE, MAX_GROUPS,
};
pub use divergence::{compute_divergence, similarity_ratio, MAX_COMPARED_CHARS};
pub use models::{FanOutGroup, FanOutResult, SessionFanOutResult};
pub use store::{FanOutStore, InMemoryFanOutStore, MAX_GRANTS};
