// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Rust driver of the live conformance harness
//! (`conformance/live/PROTOCOL.md`). Go package `livedriver`.
//!
//! A driver observes and never judges: it performs each step of a scenario and
//! records what the server did. The harness evaluates what was expected, in one
//! implementation for every language; nothing here reads a scenario's `expect`.
//!
//! [`execute`] is a whole process run and [`run`] is the same on the caller's
//! runtime. The roles are [`run_serve`] and [`run_scenario`].

mod actions;
mod client;
mod cmd;
mod reference;
mod result;
mod scenario;
mod serve;
#[cfg(test)]
mod tests;

pub use client::{run_scenario, ClientOptions, BAD_TOKEN};
pub use cmd::{execute, run};
pub use result::{RunStatus, ScenarioResult, StepFields, StepResult, CAPABILITIES, NON_JSON_BODY};
pub use scenario::{Scenario, ScenarioError, Step, MAX_REPEAT, MAX_SCENARIO_BYTES};
pub use serve::{run_serve, ServeOptions};

/// How this driver names itself.
pub const LANGUAGE: &str = "rust";
