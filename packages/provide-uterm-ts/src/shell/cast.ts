//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `cast`: play an asciicast v2 recording.
 *
 * Port of `provide.uterm.shell.commands.cast`.
 */

import { MAX_JSON_DEPTH, nestsDeeperThan } from "../control-channel/index.ts";
import { PyFloat, PyInt, pyFloat, pyJsonLoads, pyStr, pyStrip } from "../pycompat/index.ts";
import { type Pause, pauses } from "../render/pauses.ts";
import type { CommandResult } from "./dispatcher.ts";
import { answered, CommandError, fetched, parseFlags } from "./flags.ts";
import { CLEAR_SCREEN } from "./output.ts";
import type { Send } from "./web.ts";

const USAGE = "cast [--fps N] [--loop] <url>";
/** The speed of a recording unless one is said. */
export const DEFAULT_CAST_FPS = 15;
/** The most frames that a recording is cut into: 18 hours at the default speed. */
export const MAX_CAST_FRAMES = 1_000_000;

/** What JSON has besides objects, of what is an object here. */
const NO_OBJECTS = [Array, PyFloat, PyInt];

/** The seconds a value says, or nothing. */
function seconds(value: unknown): number | undefined {
  let said: number | undefined;
  if (typeof value === "number" || typeof value === "boolean") {
    said = Number(value);
  } else if (value instanceof PyFloat) {
    said = value.value;
  } else if (value instanceof PyInt) {
    said = Number(value.text);
  } else if (typeof value === "string") {
    said = pyFloat(value);
  }
  return Number.isFinite(said) ? said : undefined;
}

/** What a line of a recording says. */
function readLine(line: string): unknown {
  if (nestsDeeperThan(line, MAX_JSON_DEPTH)) {
    throw new SyntaxError(`JSON nests deeper than ${MAX_JSON_DEPTH}`);
  }
  return pyJsonLoads(line);
}

/** The time and the text of a line that records output. */
function outputEvent(line: string): [number, string] | undefined {
  let event: unknown;
  try {
    event = readLine(line);
  } catch {
    return undefined; // no event: skipped like any other line that is not output
  }
  if (!Array.isArray(event) || event.length < 3 || event[1] !== "o") {
    return undefined;
  }
  const at = seconds(event[0]);
  return at === undefined ? undefined : [at, pyStr(event[2])];
}

/** Whether a header's version is the one there is a player for. */
function isVersion2(version: unknown): boolean {
  return version === 2 || (version instanceof PyFloat && version.value === 2);
}

/** The recording's header, checked. */
function checkHeader(line: string): void {
  let header: unknown;
  try {
    header = readLine(line);
  } catch (error) {
    throw new CommandError(`invalid cast header: ${(error as Error).message}`);
  }
  if (typeof header !== "object" || header === null || NO_OBJECTS.some((kind) => header instanceof kind)) {
    throw new CommandError("invalid cast header: header is not an object");
  }
  const { version } = header as { version?: unknown };
  if (!isVersion2(version)) {
    throw new CommandError(`unsupported asciicast version: ${pyStr(version)}`);
  }
}

/** Cut a recording into frames of equal length, the first of which clears the screen. */
export async function castFrames(recording: Uint8Array, fps: number, pause: Pause = pauses()): Promise<string[]> {
  // Only at a newline: a line separator may stand in an event's text.
  const lines = new TextDecoder("utf-8", { ignoreBOM: true })
    .decode(recording)
    .split("\n")
    .filter((line) => pyStrip(line) !== "");
  if (lines.length === 0) {
    throw new CommandError("empty cast file");
  }
  checkHeader(lines[0] as string);

  const events: [number, string][] = [];
  for (const line of lines.slice(1)) {
    await pause();
    const event = outputEvent(line);
    if (event !== undefined) {
      events.push(event);
    }
  }
  const last = events.at(-1);
  if (last === undefined) {
    throw new CommandError("no output events in cast file");
  }

  const duration = 1 / fps;
  const count = Math.max(1, Math.trunc((last[0] + duration) / duration));
  if (count > MAX_CAST_FRAMES) {
    throw new CommandError(`cast file is too long (more than ${MAX_CAST_FRAMES} frames)`);
  }
  const frames = Array.from({ length: count }, () => "");
  for (const [at, text] of events) {
    // An event out of order is played in the first or the last frame at the latest.
    frames[Math.trunc(Math.min(Math.max(at / duration, 0), count - 1))] += text;
  }
  const first = frames.findIndex((text) => text !== "");
  if (first < 0) {
    throw new CommandError("cast file has no displayable output");
  }
  return [CLEAR_SCREEN, ...frames.slice(first)];
}

/** Fetch a recording and play it. */
export function cast(argument: string, send?: Send): Promise<CommandResult> {
  return answered(async () => {
    const { url, loop, fps = DEFAULT_CAST_FPS } = parseFlags(argument, USAGE, false);
    return { frames: await castFrames(await fetched(url, send), fps), fps, loop };
  });
}
