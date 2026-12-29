//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A real pseudo-terminal, behind the connector's backend interface.
 *
 * The connector reads when it is polled, but node-pty pushes; the queue here
 * is what bridges the two. It is bounded for the same reason the connector's
 * own buffer is: a child that writes faster than anybody polls must cost a
 * fixed amount of memory, not an unbounded one.
 */

import { writeSync } from "node:fs";
import type { IPty } from "node-pty";
import { getLogger, type Logger } from "../telemetry/index.ts";
import type { PtyBackend } from "./connector.ts";
import { childEnvironment } from "./environment.ts";
import { spawnInTerminal } from "./spawn.ts";

/** How much unread output is kept before the oldest is dropped. */
export const QUEUE_CAP = 1 << 20;

/**
 * Append `bytes` to `queue`, keeping at most the newest `cap` bytes.
 *
 * Oldest first: what a viewer wants is the newest output, and dropping the
 * newest would hide the thing that just went wrong.
 */
export function appendCapped(queue: Uint8Array, bytes: Uint8Array, cap: number = QUEUE_CAP): Uint8Array<ArrayBuffer> {
  const combined = new Uint8Array(queue.length + bytes.length);
  combined.set(queue);
  combined.set(bytes, queue.length);
  return combined.length > cap ? combined.slice(-cap) : combined;
}

/** What to run, and how. */
export interface SpawnOptions {
  command: string;
  args?: readonly string[];
  cols?: number;
  rows?: number;
  cwd?: string;
  /** All of the program's environment. What a session gets that asks for nothing, when left out. */
  env?: Record<string, string>;
  /** Whether the terminal shows what is typed, which it does unless told otherwise. */
  echo?: boolean;
  /** Where dropped input is written down. */
  logger?: Logger;
}

/** The most input that waits for a program to read it. What does not fit is dropped. */
export const INPUT_CAP = 1 << 20;

/** How long before a terminal that is full is offered the rest. */
const RETRY_MS = 10;

const SHELL = "/bin/sh";

/**
 * Runs what follows with nothing echoed, and says so with a null byte: what is
 * typed before is held back, or the terminal would echo it.
 */
const WITHOUT_ECHO = ["-c", `PATH="$PATH:/usr/bin:/bin" stty -echo 2>/dev/null; printf '\\0'; exec "$0" "$@"`] as const;

/** What of a terminal is not in node-pty's types. Windows has none of it. */
interface Descriptor {
  fd?: number;
  _socket?: { destroyed: boolean };
}

/**
 * The way in to a program: takes what is typed at once, and gives it to the
 * terminal as that has room.
 *
 * Not node-pty's own, which asks a full terminal again without a pause and
 * goes on writing to the number of a descriptor that is closed, by then
 * perhaps somebody else's.
 */
export class TerminalInput {
  readonly #terminal: IPty & Descriptor;
  readonly #logger: Logger;
  #waiting: Uint8Array = new Uint8Array();
  #retry: NodeJS.Timeout | undefined;
  #open = false;

  constructor(terminal: IPty, logger: Logger) {
    this.#terminal = terminal;
    this.#logger = logger;
  }

  /** From now on the program is there. */
  open(): void {
    this.#open = true;
    this.#give();
  }

  add(data: Uint8Array): void {
    if (this.#waiting.length + data.length > INPUT_CAP) {
      this.#logger.warn({ pid: this.#terminal.pid, bytes: data.length }, "pty_input_dropped");
      return;
    }
    this.#waiting = Buffer.concat([this.#waiting, data]);
    this.#give();
  }

  close(): void {
    clearTimeout(this.#retry);
    this.#waiting = new Uint8Array();
  }

  #give(): void {
    clearTimeout(this.#retry);
    const { fd, _socket: socket } = this.#terminal;
    while (this.#open && this.#waiting.length > 0 && socket?.destroyed !== true) {
      if (fd === undefined) {
        this.#terminal.write(Buffer.from(this.#waiting));
        this.#waiting = new Uint8Array();
        return;
      }
      try {
        this.#waiting = this.#waiting.subarray(writeSync(fd, this.#waiting));
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "EAGAIN") {
          this.#retry = setTimeout(() => this.#give(), RETRY_MS);
        }
        // Anything else is the program's end, which is told by itself.
        return;
      }
    }
  }
}

/**
 * Start a shell and give the connector something to read from.
 *
 * @throws {Error} If a terminal cannot be allocated.
 */
export async function spawnNodePty(options: SpawnOptions): Promise<PtyBackend & { pid: number }> {
  const { command, args = [], echo = true } = options;
  const child = await spawnInTerminal(echo ? command : SHELL, echo ? [...args] : [...WITHOUT_ECHO, command, ...args], {
    cols: options.cols ?? 80,
    rows: options.rows ?? 24,
    ...(options.cwd === undefined ? {} : { cwd: options.cwd }),
    env: options.env ?? childEnvironment(process.env),
  });

  const input = new TerminalInput(child, options.logger ?? getLogger("provide.uterm.pty"));
  let queue = new Uint8Array();
  let alive = true;
  let started = echo;
  if (started) {
    input.open();
  }

  child.onData((chunk) => {
    // node-pty hands over a string it decoded itself; the connector decodes,
    // so this goes back to bytes rather than being decoded twice.
    let text = chunk;
    if (!started) {
      started = true;
      text = chunk.replace("\0", "");
      input.open();
    }
    queue = appendCapped(queue, Buffer.from(text, "utf8"));
  });

  const exited = new Promise<void>((resolve) => {
    child.onExit(() => {
      alive = false;
      input.close();
      resolve();
    });
  });
  let closing: Promise<void> | undefined;
  function waitForExit(timeoutMs: number): Promise<void> {
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, timeoutMs);
      void exited.then(() => {
        clearTimeout(timer);
        resolve();
      });
    });
  }
  async function stop(): Promise<void> {
    if (!alive) return;
    input.close();
    // On Unix kill() sends SIGHUP. Leave the master open and onData draining
    // while a handler saves its state. Closing the master could hang it up again.
    child.kill();
    await waitForExit(1000);
    if (alive && (child as Descriptor).fd !== undefined) {
      child.kill("SIGKILL");
      await waitForExit(500);
    }
  }

  return {
    pid: child.pid,
    read(): Uint8Array | undefined {
      if (queue.length > 0) {
        const taken = queue;
        queue = new Uint8Array();
        return taken;
      }
      // Nothing queued: still running means nothing *yet*, which is not the
      // ending an empty array would report. Output that arrived before the
      // child exited is still handed over first.
      return alive ? undefined : new Uint8Array();
    },
    write(data: Uint8Array): void {
      if (!alive || closing !== undefined) {
        // Matching a real terminal, which fails once the child is gone: the
        // connector treats that as the session ending.
        throw Object.assign(new Error("the child has exited"), { code: "EIO" });
      }
      input.add(data);
    },
    isAlive(): boolean {
      return alive;
    },
    close(): Promise<void> {
      closing ??= stop();
      return closing;
    },
  };
}
