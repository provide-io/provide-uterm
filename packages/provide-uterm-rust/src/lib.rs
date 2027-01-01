// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

#![doc = include_str!("../README.md")]

/// Release version, held equal to the repository root `VERSION`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// `--cfg mutation_slice` is set by ci/mutation_gate.sh alone. It leaves out the
// modules the mutation perimeter does not use, which is what makes a rebuild
// per mutant affordable, and runs the perimeter's integration suites as unit
// tests so that a mutant links one binary (ci/mutation_slice/). `mutation_core`
// is set with it for the part of the perimeter that needs neither hub nor server,
// while `mutation_server` adds integration suites to the full library so
// hosted server tests use the real CLI and connector registry.
#[cfg(all(test, any(mutation_slice, mutation_server)))]
extern crate self as provide_uterm;
#[cfg(all(test, mutation_slice, not(mutation_server)))]
#[path = "../ci/mutation_slice/suites.rs"]
mod mutation_suites;
#[cfg(all(test, mutation_server))]
#[path = "../ci/mutation_slice/server_suites.rs"]
mod server_suites;

#[cfg(not(mutation_slice))]
pub mod annotation;
#[cfg(not(mutation_core))]
pub mod ansi;
#[cfg_attr(
    all(mutation_slice, not(mutation_server)),
    path = "../ci/mutation_slice/audit.rs"
)]
pub mod audit;
pub mod auth;
#[cfg(not(mutation_core))]
pub mod bridge;
#[cfg(any(not(mutation_slice), mutation_server))]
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
#[cfg(any(not(mutation_slice), mutation_server))]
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
#[cfg(not(mutation_core))]
pub mod fileio;
#[cfg(not(mutation_slice))]
pub mod filters;
pub mod frames;
#[cfg(not(mutation_slice))]
pub mod gateway;
#[cfg(any(not(mutation_slice), mutation_server))]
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
#[cfg(not(mutation_slice))]
pub mod overlay;
pub mod patterns;
pub mod people;
pub mod policy;
#[cfg(any(not(mutation_slice), mutation_core, mutation_server))]
mod processgroup;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod pty;
pub mod pycompat;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod recording;
pub mod redaction;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod render;
#[cfg(not(mutation_slice))]
pub mod replay;
pub mod sanitizer;
#[cfg(not(mutation_core))]
pub mod screen;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod server;
#[cfg(not(mutation_core))]
pub mod serverauth;
#[cfg(not(mutation_core))]
pub mod serverconfig;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod session;
#[cfg(not(mutation_slice))]
pub mod sessionlogger;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod shell;
#[cfg(not(mutation_slice))]
pub mod termsession;
#[cfg(test)]
mod testlog;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod transports;
#[cfg(not(mutation_core))]
pub mod tunnel;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod tunnelclient;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod vnc;
#[cfg(any(not(mutation_slice), mutation_server))]
pub mod vt;
#[cfg(not(mutation_core))]
mod wsalive;

/// Keep Unix socket fixtures inside the test runner's temporary directory.
/// The prefix stays short because socket paths on macOS have only 104 bytes.
#[cfg(all(test, unix, any(not(mutation_slice), mutation_server)))]
fn socket_test_dir() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt as _;

    tempfile::Builder::new()
        .prefix("ut")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

#[cfg(all(unix, not(mutation_slice)))]
pub mod persistent_worker;
