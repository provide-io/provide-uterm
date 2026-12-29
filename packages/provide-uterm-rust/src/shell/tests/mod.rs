// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ports of the Go package's unit tests, and properties.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used, clippy::panic)]

mod animations;
mod commands;
mod connector;
mod linebuffer;
mod media;
mod network;
mod output;
mod registry;
mod screen;

use std::sync::Mutex;

use super::*;

/// The text of a command's output.
fn text(output: CommandOutput) -> String {
    match output {
        CommandOutput::Text(text) => text.concat(),
        CommandOutput::Animated(_) => panic!("an animation"),
    }
}

/// The text a line's command puts before the prompt.
async fn run(dispatcher: &CommandDispatcher, line: &str) -> String {
    let output = text(dispatcher.dispatch(line).await);
    output.strip_suffix(PROMPT).unwrap().to_owned()
}

async fn animation(dispatcher: &CommandDispatcher, line: &str) -> AnimatedResult {
    match dispatcher.dispatch(line).await {
        CommandOutput::Animated(animation) => animation,
        CommandOutput::Text(text) => panic!("text: {text:?}"),
    }
}

/// Calls recorded by a fake binding.
#[derive(Default)]
struct Calls(Mutex<Vec<String>>);

impl Calls {
    fn add(&self, call: String) {
        self.0.lock().unwrap().push(call);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}
