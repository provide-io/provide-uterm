//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the shell says of its commands.
 *
 * Port of `provide.uterm.shell.commands.help`, but for the kinds of picture,
 * which are those that this port reads.
 */

import { fmtKv, heading } from "./output.ts";

const COMMANDS: readonly (readonly [string, string])[] = [
  ["help [cmd]", "this help text, or detail for <cmd>"],
  ["clear", "erase the terminal screen"],
  ["sessions", "list active sessions from KV registry"],
  ["sessions kill <id>", "force-terminate a session DO"],
  ["kv list", "list all KV session keys"],
  ["kv get <key>", "read a KV value"],
  ["kv set <key> <value>", "write a KV entry"],
  ["kv delete <key>", "delete a KV entry"],
  ["fetch [-X METHOD] <url> [body]", "HTTP request (GET by default)"],
  ["render [flags] <url>", "render image as ANSI art"],
  ["cast [--fps N] [--loop] <url>", "fetch and replay an asciicast v2 file"],
  ["storage list", "list DO storage keys"],
  ["storage get <key>", "read a DO storage value"],
  ["env", "show available context keys"],
  ["exit / quit", "end this shell session"],
];

/** What a bare `help` shows. */
export const SHELL_HELP = heading("ushell commands") + COMMANDS.map(([name, what]) => fmtKv(name, what)).join("");

const EXIT = "exit / quit — end this shell session.\r\n";

/** What `help <cmd>` shows. */
export const SHELL_COMMAND_HELP: Readonly<Record<string, string>> = {
  help: "help [cmd] — show all commands or detail for <cmd>.\r\n",
  clear: "clear — erase the terminal screen (ANSI reset).\r\n",
  sessions:
    "sessions — list all sessions from the KV registry.\r\n" +
    "sessions kill <id> — force-terminate a session Durable Object.\r\n",
  kv:
    "kv list                  — list all KV keys with session: prefix.\r\n" +
    "kv get <key>             — read a KV value (session: prefix added if absent).\r\n" +
    "kv set <key> <value>     — write a KV entry.\r\n" +
    "kv delete <key>          — delete a KV entry.\r\n",
  fetch:
    "fetch [-X METHOD] <url> [body] — HTTP request.\r\n" +
    "  Default method is GET.  Use -X POST, -X PUT, etc. to change it.\r\n" +
    "  Optional body is sent as the request body.\r\n" +
    "  Supports http:// and https:// URLs.\r\n",
  storage:
    "storage list         — list all DO storage keys.\r\nstorage get <key>    — read a DO storage value by key.\r\n",
  env: "env — show available context keys and their types.\r\n",
  render:
    "render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] [--loop] <url>\r\n" +
    "  Render an image as ANSI art in the terminal.\r\n" +
    "  Supports PNG, JPEG, GIF, APNG, WebP, BMP and TIFF.\r\n" +
    "  Supports http:// and https:// URLs.\r\n" +
    "  At most 1000 columns, 500 rows and 1000 frames per second.\r\n" +
    "  Animated images stream frames; use --loop to repeat.\r\n",
  cast:
    "cast [--fps N] [--loop] <url>\r\n" +
    "  Fetch and replay an asciicast v2 (.cast) recording file.\r\n" +
    "  Supports http:// and https:// URLs.\r\n" +
    "  --fps N    playback speed (default: 15, at most 1000)\r\n" +
    "  --loop     repeat the recording until interrupted\r\n",
  exit: EXIT,
  quit: EXIT,
};
