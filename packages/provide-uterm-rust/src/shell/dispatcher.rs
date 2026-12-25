// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Command lines to commands.

use std::sync::Arc;

use super::context::{CommandOutput, ShellContext};
use super::download::Downloader;
use super::help::{command_help, help_text};
use super::output::{
    error_msg, fmt_kv, heading, info_msg, BOLD, CLEAR_SCREEN, DEFAULT_KV_WIDTH, RESET,
};
use super::{media, registry};
use crate::pycompat::{split_word, str_repr, strip};

/// Parses command lines and runs the commands.
#[derive(Clone, Default)]
pub struct CommandDispatcher {
    ctx: ShellContext,
    downloader: Arc<Downloader>,
}

impl CommandDispatcher {
    /// A dispatcher over a context.
    #[must_use]
    pub fn new(ctx: ShellContext) -> Self {
        Self {
            ctx,
            downloader: Arc::default(),
        }
    }

    /// The context commands run in.
    pub(super) const fn context(&self) -> &ShellContext {
        &self.ctx
    }

    /// Runs a completed line. A failure is output too: a red `error:` line.
    ///
    /// Dropping the future abandons the command. Needs a Tokio runtime with
    /// time and I/O enabled.
    pub async fn dispatch(&self, line: &str) -> CommandOutput {
        let line = strip(line);
        // Ctrl+C was echoed already: just show the prompt again.
        if line.is_empty() || line == "\x03" {
            return CommandOutput::text("");
        }
        let (command, arg) = split_word(line);
        let command = command.to_lowercase();
        match command.as_str() {
            "exit" | "quit" | "\x04" => CommandOutput::text(&info_msg("Goodbye.\r\n")),
            "help" if arg.is_empty() => CommandOutput::text(&help_text()),
            "help" => match command_help(&arg.to_lowercase()) {
                Some(help) => CommandOutput::text(help),
                None => error(&format!("no help for {}", str_repr(arg))),
            },
            "clear" => CommandOutput::text(CLEAR_SCREEN),
            "py" if arg.is_empty() => error("usage: py <expr>"),
            "py" => error("py: unavailable in the Rust build (Python sandbox not ported)"),
            "sessions" => match arg.strip_prefix("kill ") {
                Some(id) => registry::sessions_kill(&self.ctx, strip(id)).await,
                None if arg == "kill" => registry::sessions_kill(&self.ctx, "").await,
                None => registry::sessions(&self.ctx).await,
            },
            "kv" => registry::kv(&self.ctx, arg).await,
            "storage" => registry::storage(&self.ctx, arg).await,
            "fetch" => self.downloader.fetch_command(arg).await,
            "render" => media::render(&self.downloader, arg).await,
            "cast" => media::cast(&self.downloader, arg).await,
            "env" => self.env(),
            _ => error(&format!(
                "unknown command: {} — type {BOLD}help{RESET}",
                str_repr(&command)
            )),
        }
    }

    /// Lists the bindings of `env` with their types, or without one the names
    /// in the context.
    fn env(&self) -> CommandOutput {
        let public = |name: &str| !name.starts_with('_');
        let lines: String = if let Some(env) = &self.ctx.env {
            let attrs = env.attrs();
            let attrs = attrs.iter().filter(|(name, _)| public(name));
            attrs
                .map(|(name, kind)| fmt_kv(name, kind, DEFAULT_KV_WIDTH))
                .collect()
        } else {
            let names = self.ctx.names().into_iter().filter(|name| public(name));
            names
                .map(|name| fmt_kv(name, "", DEFAULT_KV_WIDTH))
                .collect()
        };
        if lines.is_empty() {
            return CommandOutput::text(&info_msg("(empty context)"));
        }
        CommandOutput::text(&(heading("context") + &lines))
    }
}

/// An error line and the prompt.
pub(super) fn error(text: &str) -> CommandOutput {
    CommandOutput::text(&error_msg(text))
}
