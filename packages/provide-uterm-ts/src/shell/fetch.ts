//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `fetch`: make a request and show the beginning of the answer.
 *
 * Port of `provide.uterm.shell.commands.fetch`.
 */

import { PY_SPACE_CLASS, pyTake } from "../pycompat/index.ts";
import type { CommandOutput } from "./dispatcher.ts";
import { errorMsg, GREEN, PROMPT, RED, RESET, YELLOW } from "./output.ts";
import { FETCH_TIMEOUT_S, request, type Send } from "./web.ts";

const USAGE = "usage: fetch [-X METHOD] <url> [body]";
/** As many characters of an answer as are shown. */
const SHOWN_CHARS = 800;
/** As much as is read for them. */
const READ_BYTES = 4096;

const FIRST_WORD = new RegExp(`^(.*?)(?:${PY_SPACE_CLASS}+(.*))?$`, "s");

/** The first word, and what follows it. */
function firstWord(text: string): [string, string | undefined] {
  const [, word, rest] = FIRST_WORD.exec(text) as unknown as [string, string, string | undefined];
  return [word, rest];
}

function color(status: number): string {
  if (status < 400) {
    return GREEN;
  }
  return status < 500 ? YELLOW : RED;
}

/** Make the request that a line says. */
export async function fetchCommand(argument: string, send?: Send): Promise<CommandOutput> {
  let method = "GET";
  let rest = argument;
  const [flag, afterFlag = ""] = firstWord(argument);
  if (flag === "-X") {
    const [said, target = ""] = firstWord(afterFlag);
    method = said.toUpperCase();
    rest = target;
  }
  const [url, body] = firstWord(rest);
  if (url === "") {
    return [errorMsg(USAGE) + PROMPT];
  }
  try {
    const answer = await request(method, url, { body, maxBytes: READ_BYTES, timeoutS: FETCH_TIMEOUT_S, send });
    const text = new TextDecoder("utf-8", { ignoreBOM: true }).decode(answer.body);
    const shown = pyTake(text, SHOWN_CHARS);
    const goesOn = shown.length < text.length ? " …" : "";
    return [
      `${color(answer.status)}HTTP ${answer.status}${RESET}\r\n${shown.replaceAll("\n", "\r\n")}${goesOn}\r\n${PROMPT}`,
    ];
  } catch (error) {
    return [errorMsg((error as Error).message) + PROMPT];
  }
}
