// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Command lines through the dispatcher: no panic, and every answer is text that
//! ends with the prompt.
//!
//! The first byte picks a command, so that its argument is what is fuzzed. No
//! line may name a host or a file: those that hold a `:` are skipped.

#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use provide_uterm::shell::{CommandDispatcher, CommandOutput, PROMPT};
use tokio::runtime::{Builder, Runtime};

static RUNTIME: LazyLock<Runtime> =
    LazyLock::new(|| Builder::new_current_thread().enable_all().build().unwrap());

const COMMANDS: [&str; 10] = [
    "",
    "help ",
    "py ",
    "sessions ",
    "kv ",
    "fetch ",
    "storage ",
    "env ",
    "render ",
    "cast ",
];

fuzz_target!(|data: &[u8]| {
    let [command, arg @ ..] = data else {
        return;
    };
    let arg = String::from_utf8_lossy(arg);
    if arg.contains(':') {
        return;
    }
    let command = COMMANDS[usize::from(*command) % COMMANDS.len()];
    let dispatcher = CommandDispatcher::default();
    match RUNTIME.block_on(dispatcher.dispatch(&format!("{command}{arg}"))) {
        CommandOutput::Text(text) => assert!(text.concat().ends_with(PROMPT)),
        CommandOutput::Animated(_) => panic!("nothing to play"),
    }
});
