//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What every command of `uterm-ts` is, and what it runs in. */

import type { ReadStream, WriteStream } from "node:tty";

/** The terminal a command was started on, if it was. */
export interface Console {
  input: ReadStream;
  output: WriteStream;
}

/** What a command runs in. */
export interface Surroundings {
  env: Readonly<Record<string, string | undefined>>;
  /** Tell whoever started it something: standard error. */
  say(line: string): void;
  /** Give what was asked for: standard output. */
  print(line: string): void;
  /** Where it was started. Not looked at by a command that has no use for it. */
  terminal(): Console;
  /** Resolves when it is time to stop. */
  until(): Promise<void>;
}

/** Something wrong with how a command was called. */
export class UsageError extends Error {}

/** One command. */
export interface Command {
  usage: string;
  /**
   * Do it.
   *
   * @returns The exit code: zero when it went well, one when it did not.
   * @throws {UsageError} When nobody can make sense of `argv`.
   */
  run(argv: readonly string[], surroundings: Surroundings): Promise<number>;
}

/** What `parse` makes of a command line, whose own errors are the caller's mistakes. */
export function parsed<T>(parse: () => T): T {
  try {
    return parse();
  } catch (error) {
    throw new UsageError((error as Error).message);
  }
}

/** The highest port there is. */
const MAX_PORT = 65_535;

/** The port that `text` is, which `name` was given. */
export function portOf(name: string, text: string, least = 0): number {
  if (!/^\d+$/.test(text) || Number(text) < least || Number(text) > MAX_PORT) {
    throw new UsageError(`${name} must be a number from ${least} to ${MAX_PORT}, got ${JSON.stringify(text)}`);
  }
  return Number(text);
}
