// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm` — the provide-uterm command line: `server`, `proxy`, `listen`,
//! `share`, `tunnel`, `inspect`, `watch` and `audit`.

use std::process::ExitCode;

use provide_uterm::cli::{execute, Console};

fn main() -> ExitCode {
    let code = execute(std::env::args_os(), &Console::stdio());
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
