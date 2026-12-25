//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What every command of `uterm-ts` is, and what it runs in. */

/** What a command runs in. */
export interface Surroundings {
  env: Readonly<Record<string, string | undefined>>;
  /** Tell whoever started it something: standard error. */
  say(line: string): void;
  /** Give what was asked for: standard output. */
  print(line: string): void;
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
