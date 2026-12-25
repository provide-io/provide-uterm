//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

// helpText is the top-level "help" output. Byte-for-byte port of
// commands/help.py:_HELP.
var helpText = Heading("ushell commands") +
	FmtKVDefault("help [cmd]", "this help text, or detail for <cmd>") +
	FmtKVDefault("clear", "erase the terminal screen") +
	FmtKVDefault("py <expr>", "evaluate Python expression or statement") +
	FmtKVDefault("sessions", "list active sessions from KV registry") +
	FmtKVDefault("sessions kill <id>", "force-terminate a session DO") +
	FmtKVDefault("kv list", "list all KV session keys") +
	FmtKVDefault("kv get <key>", "read a KV value") +
	FmtKVDefault("kv set <key> <value>", "write a KV entry") +
	FmtKVDefault("kv delete <key>", "delete a KV entry") +
	FmtKVDefault("fetch [-X METHOD] <url> [body]", "HTTP request (GET by default)") +
	FmtKVDefault("render [flags] <url>", "render image as ANSI art") +
	FmtKVDefault("cast [--fps N] [--loop] <url>", "fetch and replay an asciicast v2 file") +
	FmtKVDefault("storage list", "list DO storage keys") +
	FmtKVDefault("storage get <key>", "read a DO storage value") +
	FmtKVDefault("env", "show available context keys") +
	FmtKVDefault("exit / quit", "end this shell session")

// commandHelp holds the per-command detail text for "help <cmd>". Byte-for-byte
// port of commands/help.py:_COMMAND_HELP.
var commandHelp = map[string]string{
	"help":  "help [cmd] — show all commands or detail for <cmd>.\r\n",
	"clear": "clear — erase the terminal screen (ANSI reset).\r\n",
	"py": "py <expr> — evaluate a Python expression or exec a statement.\r\n" +
		"Variables persist across py calls for the session lifetime.\r\n" +
		"Available: json, datetime, re, hashlib, base64, plus safe builtins.\r\n",
	"sessions": "sessions — list all sessions from the KV registry.\r\n" +
		"sessions kill <id> — force-terminate a session Durable Object.\r\n",
	"kv": "kv list                  — list all KV keys with session: prefix.\r\n" +
		"kv get <key>             — read a KV value (session: prefix added if absent).\r\n" +
		"kv set <key> <value>     — write a KV entry.\r\n" +
		"kv delete <key>          — delete a KV entry.\r\n",
	"fetch": "fetch [-X METHOD] <url> [body] — HTTP request.\r\n" +
		"  Default method is GET.  Use -X POST, -X PUT, etc. to change it.\r\n" +
		"  Optional body is sent as the request body.\r\n" +
		"  Supports http:// and https:// URLs.\r\n",
	"storage": "storage list         — list all DO storage keys.\r\nstorage get <key>    — read a DO storage value by key.\r\n",
	"env":     "env — show available context keys and their types.\r\n",
	"render": "render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] [--loop] <url>\r\n" +
		"  Render an image as ANSI art in the terminal.\r\n" +
		"  Supports PNG, JPEG, GIF, APNG, WebP, BMP, TIFF, and more.\r\n" +
		"  Supports http:// and https:// URLs.\r\n" +
		"  At most 1000 columns, 500 rows and 1000 frames per second.\r\n" +
		"  Animated images stream frames; use --loop to repeat.\r\n" +
		"  Requires: pip install 'provide-uterm[emulator]'\r\n",
	"cast": "cast [--fps N] [--loop] <url>\r\n" +
		"  Fetch and replay an asciicast v2 (.cast) recording file.\r\n" +
		"  Supports http:// and https:// URLs.\r\n" +
		"  --fps N    playback speed (default: 15, at most 1000)\r\n" +
		"  --loop     repeat the recording until interrupted\r\n",
	"exit": "exit / quit — end this shell session.\r\n",
	"quit": "exit / quit — end this shell session.\r\n",
}
