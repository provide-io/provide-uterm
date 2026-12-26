//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A command of `uterm-ts` while it runs, and what it says. */

import { onTestFinished } from "vitest";
import type { Console } from "../cli/command.ts";
import { runUterm } from "../cli/main.ts";

/** One that was started. */
export interface StartedCommand {
  /** The lines of its standard error and of its standard output. */
  said: string[];
  printed: string[];
  /** Resolves once it waits for its end; rejects when it ended before. */
  up: Promise<void>;
  /** Its exit code. */
  code: Promise<number>;
  /** Ask it to stop, and give its exit code. */
  stop(): Promise<number>;
}

/** For a command that has no use for a terminal. */
export function noTerminal(): never {
  throw new Error("this test has no terminal");
}

/** Start `argv`, on `terminal` when it uses one. It is stopped when the test ends, if it still runs. */
export function startCommand(
  argv: readonly string[],
  env: Record<string, string> = {},
  terminal?: Console,
): StartedCommand {
  const said: string[] = [];
  const printed: string[] = [];
  let release!: () => void;
  const stopped = new Promise<void>((resolve) => {
    release = resolve;
  });
  let settle!: { up(): void; ended(error: Error): void };
  const up = new Promise<void>((resolve, reject) => {
    settle = { up: resolve, ended: reject };
  });
  const code = runUterm(argv, {
    env,
    say: (line) => said.push(line),
    print: (line) => printed.push(line),
    terminal: terminal === undefined ? noTerminal : () => terminal,
    until: () => {
      settle.up();
      return stopped;
    },
  });
  // Nobody may be waiting for it: a command that is refused is asked for its code.
  up.catch(() => undefined);
  void code.then(() => settle.ended(new Error(`ended: ${said.join("; ")}`)));
  const stop = () => {
    release();
    return code;
  };
  onTestFinished(async () => {
    await stop();
  });
  return { said, printed, up, code, stop };
}
