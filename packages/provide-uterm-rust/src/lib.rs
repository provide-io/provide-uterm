// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

#![doc = include_str!("../README.md")]

/// Release version, held equal to the repository root `VERSION`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// `--cfg mutation_slice` is set by ci/mutation_gate.sh alone. It leaves out the
// modules the mutation perimeter does not use, which is what makes a rebuild
// per mutant affordable, and runs the perimeter's integration suites as unit
// tests so that a mutant links one binary (ci/mutation_slice/). `mutation_core`
// is set with it for the part of the perimeter that needs neither hub nor server.
#[cfg(all(test, mutation_slice))]
extern crate self as provide_uterm;
#[cfg(all(test, mutation_slice))]
#[path = "../ci/mutation_slice/suites.rs"]
mod mutation_suites;

#[cfg(not(mutation_slice))]
pub mod annotation;
#[cfg(not(mutation_slice))]
pub mod ansi;
#[cfg_attr(mutation_slice, path = "../ci/mutation_slice/audit.rs")]
pub mod audit;
pub mod auth;
#[cfg(not(mutation_core))]
pub mod bridge;
#[cfg(not(mutation_slice))]
pub mod capturestate;
#[cfg(not(mutation_slice))]
pub mod channels;
#[cfg(not(mutation_slice))]
pub mod cli;
#[cfg(not(mutation_core))]
pub mod client;
#[cfg(not(mutation_slice))]
pub mod colors;
#[cfg(not(mutation_core))]
#[cfg_attr(mutation_slice, path = "../ci/mutation_slice/connectors.rs")]
pub mod connectors;
pub mod controlchannel;
#[cfg(not(mutation_slice))]
pub mod controlplane;
pub mod ctrlmsg;
pub mod deckmux;
pub mod defaults;
#[cfg(not(mutation_slice))]
pub mod detection;
#[cfg(not(mutation_slice))]
pub mod embed;
#[cfg(not(mutation_slice))]
pub mod emulator;
#[cfg(not(mutation_core))]
pub mod fanout;
#[cfg(not(mutation_slice))]
pub mod fileio;
#[cfg(not(mutation_slice))]
pub mod filters;
pub mod frames;
#[cfg(not(mutation_slice))]
pub mod gateway;
#[cfg(not(mutation_slice))]
pub mod graphical;
#[cfg(not(mutation_core))]
pub mod gui;
#[cfg(not(mutation_core))]
pub mod hub;
#[cfg(not(mutation_slice))]
pub mod lineeditor;
#[cfg(not(mutation_slice))]
pub mod livedriver;
#[cfg(not(mutation_slice))]
pub mod manager;
#[cfg(not(mutation_slice))]
pub mod mcp;
pub mod policy;
#[cfg(not(mutation_slice))]
mod processgroup;
#[cfg(not(mutation_slice))]
pub mod pty;
pub mod pycompat;
#[cfg(not(mutation_slice))]
pub mod recording;
pub mod redaction;
#[cfg(not(mutation_slice))]
pub mod render;
#[cfg(not(mutation_slice))]
pub mod replay;
pub mod sanitizer;
#[cfg(not(mutation_core))]
pub mod screen;
#[cfg(not(mutation_slice))]
pub mod server;
#[cfg(not(mutation_core))]
pub mod serverauth;
#[cfg(not(mutation_core))]
pub mod serverconfig;
#[cfg(not(mutation_slice))]
pub mod session;
#[cfg(not(mutation_slice))]
pub mod sessionlogger;
#[cfg(not(mutation_slice))]
pub mod shell;
#[cfg(not(mutation_slice))]
pub mod termsession;
#[cfg(test)]
mod testlog;
#[cfg(not(mutation_slice))]
pub mod transports;
#[cfg(not(mutation_slice))]
pub mod tunnel;
#[cfg(not(mutation_slice))]
pub mod tunnelclient;
#[cfg(not(mutation_slice))]
pub mod vnc;
#[cfg(not(mutation_slice))]
pub mod vt;
