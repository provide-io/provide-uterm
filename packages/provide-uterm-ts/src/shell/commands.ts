//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The commands of the shell, besides those that the dispatcher answers itself. */

import type { LoadCodec } from "../render/codecs.ts";
import { cast } from "./cast.ts";
import type { ShellCommand } from "./dispatcher.ts";
import { fetchCommand } from "./fetch.ts";
import { errorMsg, PROMPT } from "./output.ts";
import { render } from "./render.ts";
import type { Send } from "./web.ts";

/** A command about what only a Worker has. */
const without = (what: string) => [errorMsg(`${what} not available`) + PROMPT];

/** Each command by its name. A host that has what they are about puts its own in place of the first three. */
export function shellCommands(send?: Send, codec?: LoadCodec): Record<string, ShellCommand> {
  return {
    kv: () => without("SESSION_REGISTRY KV binding"),
    sessions: (argument) =>
      argument === "kill" || argument.startsWith("kill ")
        ? without("SESSION_RUNTIME DO binding")
        : [errorMsg("list_kv_sessions not available in this context") + PROMPT],
    storage: () => [errorMsg("storage not available in this context") + PROMPT],
    fetch: (argument) => fetchCommand(argument, send),
    render: (argument) => render(argument, send, codec),
    cast: (argument) => cast(argument, send),
  };
}
