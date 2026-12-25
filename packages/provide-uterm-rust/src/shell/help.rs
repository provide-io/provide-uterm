// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `help` texts.

use super::output::{fmt_kv, heading, DEFAULT_KV_WIDTH};

/// Each command and its one-line summary.
const COMMANDS: [(&str, &str); 16] = [
    ("help [cmd]", "this help text, or detail for <cmd>"),
    ("clear", "erase the terminal screen"),
    ("py <expr>", "evaluate Python expression or statement"),
    ("sessions", "list active sessions from KV registry"),
    ("sessions kill <id>", "force-terminate a session DO"),
    ("kv list", "list all KV session keys"),
    ("kv get <key>", "read a KV value"),
    ("kv set <key> <value>", "write a KV entry"),
    ("kv delete <key>", "delete a KV entry"),
    (
        "fetch [-X METHOD] <url> [body]",
        "HTTP request (GET by default)",
    ),
    ("render [flags] <url>", "render image as ANSI art"),
    (
        "cast [--fps N] [--loop] <url>",
        "fetch and replay an asciicast v2 file",
    ),
    ("storage list", "list DO storage keys"),
    ("storage get <key>", "read a DO storage value"),
    ("env", "show available context keys"),
    ("exit / quit", "end this shell session"),
];

/// The output of a bare `help`.
pub(super) fn help_text() -> String {
    let lines = COMMANDS.map(|(command, summary)| fmt_kv(command, summary, DEFAULT_KV_WIDTH));
    heading("ushell commands") + &lines.concat()
}

/// The output of `help <command>`.
pub(super) fn command_help(command: &str) -> Option<&'static str> {
    Some(match command {
        "help" => "help [cmd] — show all commands or detail for <cmd>.\r\n",
        "clear" => "clear — erase the terminal screen (ANSI reset).\r\n",
        "py" => concat!(
            "py <expr> — evaluate a Python expression or exec a statement.\r\n",
            "Variables persist across py calls for the session lifetime.\r\n",
            "Available: json, datetime, re, hashlib, base64, plus safe builtins.\r\n",
        ),
        "sessions" => concat!(
            "sessions — list all sessions from the KV registry.\r\n",
            "sessions kill <id> — force-terminate a session Durable Object.\r\n",
        ),
        "kv" => concat!(
            "kv list                  — list all KV keys with session: prefix.\r\n",
            "kv get <key>             — read a KV value (session: prefix added if absent).\r\n",
            "kv set <key> <value>     — write a KV entry.\r\n",
            "kv delete <key>          — delete a KV entry.\r\n",
        ),
        "fetch" => concat!(
            "fetch [-X METHOD] <url> [body] — HTTP request.\r\n",
            "  Default method is GET.  Use -X POST, -X PUT, etc. to change it.\r\n",
            "  Optional body is sent as the request body.\r\n",
            "  Supports http:// and https:// URLs.\r\n",
        ),
        "storage" => "storage list         — list all DO storage keys.\r\nstorage get <key>    — read a DO storage value by key.\r\n",
        "env" => "env — show available context keys and their types.\r\n",
        "render" => concat!(
            "render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] [--loop] <url>\r\n",
            "  Render an image as ANSI art in the terminal.\r\n",
            "  Supports PNG, JPEG, GIF, APNG, WebP, BMP, TIFF, and more.\r\n",
            "  Supports http:// and https:// URLs.\r\n",
            "  At most 1000 columns, 500 rows and 1000 frames per second.\r\n",
            "  Animated images stream frames; use --loop to repeat.\r\n",
            "  Requires: pip install 'provide-uterm[emulator]'\r\n",
        ),
        "cast" => concat!(
            "cast [--fps N] [--loop] <url>\r\n",
            "  Fetch and replay an asciicast v2 (.cast) recording file.\r\n",
            "  Supports http:// and https:// URLs.\r\n",
            "  --fps N    playback speed (default: 15, at most 1000)\r\n",
            "  --loop     repeat the recording until interrupted\r\n",
        ),
        "exit" | "quit" => "exit / quit — end this shell session.\r\n",
        _ => return None,
    })
}
