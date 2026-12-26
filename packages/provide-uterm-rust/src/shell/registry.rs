// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The commands over the registry and storage bindings: `sessions`, `kv` and
//! `storage`.

use std::borrow::Cow;

use serde_json::{Map, Value};

use super::context::{CommandOutput, ShellContext};
use super::output::{error_msg, fmt_table, info_msg, success_msg, CYAN, DIM, RESET};
use crate::pycompat::{
    dumps_map, loads, spelled_out, split_word, str_value, strip, truthy, DumpsOptions,
};
use crate::session::BoxError;

/// The prefix of the session entries in the KV registry.
const KV_PREFIX: &str = "session:";

/// What a tunnel is opened with, as itself or as a digest. It stands in the
/// tunnel's entry for the session's object, and for nobody who reads the entry.
const TUNNEL_SECRETS: [&str; 10] = [
    "worker_token",
    "worker_token_hash",
    "share_token",
    "share_token_hash",
    "share_invite_token",
    "share_invite_hash",
    "control_token",
    "control_token_hash",
    "control_invite_token",
    "control_invite_hash",
];

/// A stored entry without what its tunnel is opened with, since a shell is
/// recorded. What is no entry has nothing of the kind, and stays as it is.
fn entry_as_shown(stored: String) -> String {
    let Ok(Value::Object(mut entry)) = loads(&spelled_out(&stored)) else {
        return stored;
    };
    entry.retain(|name, _| !TUNNEL_SECRETS.contains(&name.as_str()));
    dumps_map(&entry, &DumpsOptions::WIRE)
}

/// `result`'s text, or its error's, as a command's output.
fn finish(result: Result<String, BoxError>) -> CommandOutput {
    let text = result.unwrap_or_else(|error| error_msg(&error.to_string()));
    CommandOutput::text(&text)
}

fn field(session: &Map<String, Value>, key: &str) -> String {
    session.get(key).map_or_else(|| "?".to_owned(), str_value)
}

/// `sessions`.
pub(super) async fn sessions(ctx: &ShellContext) -> CommandOutput {
    let Some(lister) = &ctx.list_kv_sessions else {
        let text = error_msg("list_kv_sessions not available in this context");
        return CommandOutput::text(&text);
    };
    finish(lister.list().await.map(|sessions| {
        if sessions.is_empty() {
            return info_msg("no sessions found");
        }
        let row = |session: &Map<String, Value>| {
            let live = session.get("connected").is_some_and(truthy);
            [
                field(session, "session_id"),
                field(session, "lifecycle_state"),
                field(session, "connector_type"),
                if live { "live" } else { "idle" }.to_owned(),
            ]
        };
        let rows: Vec<[String; 4]> = sessions.iter().map(row).collect();
        fmt_table(&rows, Some(&["session_id", "state", "type", "status"]))
    }))
}

/// `sessions kill <session_id>`.
pub(super) async fn sessions_kill(ctx: &ShellContext, session_id: &str) -> CommandOutput {
    if session_id.is_empty() {
        return CommandOutput::text(&error_msg("usage: sessions kill <session_id>"));
    }
    let Some(runtime) = ctx.env.as_ref().and_then(|env| env.runtime()) else {
        return CommandOutput::text(&error_msg("SESSION_RUNTIME DO binding not available"));
    };
    let killed = runtime.kill(session_id).await;
    finish(killed.map(|()| success_msg(&format!("kill signal sent to {session_id}"))))
}

/// A subcommand, in lower case, and its argument.
fn subcommand(arg: &str) -> (String, &str) {
    let (name, rest) = split_word(arg);
    (name.to_lowercase(), strip(rest))
}

/// Key names, one per line, or `empty` if there are none to show.
fn key_lines(names: &[String], empty: &str) -> String {
    let shown = names.iter().filter(|name| !name.is_empty());
    let lines: String = shown
        .flat_map(|name| ["  ", CYAN, name, RESET, "\r\n"])
        .collect();
    if lines.is_empty() {
        return info_msg(empty);
    }
    lines
}

fn key_value(key: &str, value: Option<&str>) -> String {
    match value {
        Some(value) => format!("{DIM}{key}{RESET}\r\n{value}\r\n"),
        None => info_msg(&format!("key not found: {key}")),
    }
}

fn with_prefix(key: &str) -> Cow<'_, str> {
    if key.starts_with(KV_PREFIX) {
        Cow::Borrowed(key)
    } else {
        Cow::Owned(format!("{KV_PREFIX}{key}"))
    }
}

/// `kv list|get|set|delete`.
pub(super) async fn kv(ctx: &ShellContext, arg: &str) -> CommandOutput {
    let Some(kv) = ctx.env.as_ref().and_then(|env| env.registry()) else {
        return CommandOutput::text(&error_msg("SESSION_REGISTRY KV binding not available"));
    };
    let usage = |usage: &str| CommandOutput::text(&error_msg(&format!("usage: {usage}")));
    let (name, arg) = subcommand(arg);
    match name.as_str() {
        "list" => finish(
            kv.list(KV_PREFIX)
                .await
                .map(|names| key_lines(&names, "no keys found")),
        ),
        "get" if arg.is_empty() => usage("kv get <key>"),
        "get" => {
            let key = with_prefix(arg);
            let entry = kv.get(&key).await;
            finish(entry.map(|v| key_value(&key, v.map(entry_as_shown).as_deref())))
        }
        "set" => {
            let (key, value) = split_word(arg);
            if value.is_empty() {
                return usage("kv set <key> <value>");
            }
            let key = with_prefix(key);
            let set = kv.put(&key, value).await;
            finish(set.map(|()| success_msg(&format!("set {key}"))))
        }
        "delete" if arg.is_empty() => usage("kv delete <key>"),
        "delete" => {
            let key = with_prefix(arg);
            let deleted = kv.delete(&key).await;
            finish(deleted.map(|()| success_msg(&format!("deleted {key}"))))
        }
        _ => usage("kv list | kv get <key> | kv set <key> <value> | kv delete <key>"),
    }
}

/// `storage list|get`.
pub(super) async fn storage(ctx: &ShellContext, arg: &str) -> CommandOutput {
    let Some(storage) = &ctx.storage else {
        return CommandOutput::text(&error_msg("storage not available in this context"));
    };
    let (name, key) = subcommand(arg);
    match name.as_str() {
        "list" => finish(
            storage
                .list()
                .await
                .map(|names| key_lines(&names, "no storage keys found")),
        ),
        "get" if key.is_empty() => CommandOutput::text(&error_msg("usage: storage get <key>")),
        "get" => finish(storage.get(key).await.map(|v| key_value(key, v.as_deref()))),
        _ => CommandOutput::text(&error_msg("usage: storage list | storage get <key>")),
    }
}
