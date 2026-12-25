// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `uterm` command line. Go package `cli`; reference `provide.uterm.cli`.
//!
//! The recorder of hosted sessions ([`SessionRecorder`]) lives here too, as it
//! does in Go: the `server` command's session registry is what owns one.

mod recording_writer;
mod session_recording;
mod session_recording_settle;

pub use session_recording::{RecorderError, SessionRecorder};
