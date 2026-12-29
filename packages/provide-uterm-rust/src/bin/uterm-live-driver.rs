// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm-live-driver` — the Rust driver of the cross-language live
//! conformance harness (`conformance/live/PROTOCOL.md`).

use std::process::ExitCode;

use provide_uterm::cli::Console;
use provide_uterm::livedriver::execute;

fn main() -> ExitCode {
    let code = execute(std::env::args_os(), std::io::stdin(), &Console::stdio());
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
