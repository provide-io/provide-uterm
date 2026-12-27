//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The terminals that can be shared: one of its own for a program, and the one
 * the command itself runs in.
 *
 * Port of `provide.uterm.tunnel.pty_capture`.
 */

import { accessSync, constants, statSync } from "node:fs";
import { delimiter, join } from "node:path";
import type { ReadStream, WriteStream } from "node:tty";
import { spawnInTerminal, TerminalInput } from "../pty/index.ts";
import { getLogger } from "../telemetry/index.ts";
import type { BridgeSource } from "./share.ts";

/** A terminal that is shared until it ends or is closed. */
export interface SharedTerminal extends BridgeSource {
  close(): Promise<void>;
}

/** What waits to be read before a program has to stop writing. */
const MAX_WAITING_BYTES = 1 << 20;

/** How long a program has to end once its terminal is gone. */
const HANG_UP_MS = 1000;

const DEFAULT_SHELL = "/bin/sh";

/** What came and nobody has read yet. Reading an empty one waits, and nothing at all is its end. */
class Unread {
  readonly #room: (much: boolean) => void;
  readonly #chunks: Uint8Array[] = [];
  #size = 0;
  #neverWaits = false;
  #ended = false;
  #wake: () => void = () => undefined;

  /** @param room Told whether there is room for more, whenever that changes. */
  constructor(room: (much: boolean) => void) {
    this.#room = room;
  }

  add(chunk: Uint8Array): void {
    if (this.#ended || (this.#neverWaits && this.#size >= MAX_WAITING_BYTES)) {
      return;
    }
    this.#chunks.push(chunk);
    this.#size += chunk.length;
    if (this.#size >= MAX_WAITING_BYTES && !this.#neverWaits) {
      this.#room(false);
    }
    this.#wake();
  }

  /** Whoever writes waits no more: what there is no room for is lost from now on. */
  neverWait(): void {
    this.#neverWaits = true;
    this.#room(true);
  }

  /** What came before is still read, and nothing comes any more. */
  end(): void {
    this.#ended = true;
    this.#wake();
  }

  async read(size: number): Promise<Uint8Array> {
    let first = this.#chunks.shift();
    while (first === undefined) {
      if (this.#ended) {
        return new Uint8Array();
      }
      await new Promise<void>((resolve) => {
        this.#wake = resolve;
      });
      first = this.#chunks.shift();
    }
    const taken = first.subarray(0, size);
    if (taken.length < first.length) {
      this.#chunks.unshift(first.subarray(size));
    }
    const wasFull = this.#size >= MAX_WAITING_BYTES;
    this.#size -= taken.length;
    // Draining after close must leave the terminal paused. A child winding
    // down has already resumed in neverWait and needs no more notifications.
    if (!this.#ended && !this.#neverWaits && wasFull && this.#size < MAX_WAITING_BYTES) {
      this.#room(true);
    }
    return taken;
  }
}

/** Where `program` is, as a shell would find it, or nothing. */
export function findProgram(program: string, path: string): string | undefined {
  const candidates = program.includes("/")
    ? [program]
    : path.split(delimiter).map((directory) => join(directory === "" ? "." : directory, program));
  return candidates.find((candidate) => {
    try {
      accessSync(candidate, constants.X_OK);
      return statSync(candidate).isFile();
    } catch {
      return false;
    }
  });
}

type Environment = Readonly<Record<string, string | undefined>>;

/**
 * The file and the arguments of `command`, or of the user's shell when there is
 * none.
 *
 * @throws {Error} When there is no such program.
 */
export function programOf(command: readonly string[], env: Environment): [string, ...string[]] {
  const [program, ...args] = command.length > 0 ? command : [env.SHELL || DEFAULT_SHELL];
  const file = findProgram(program as string, env.PATH ?? "");
  if (file === undefined) {
    throw new Error(`cannot start ${program}: no such program`);
  }
  return [file, ...args];
}

/**
 * Run a program in a terminal of its own, with everything `env` holds: it is
 * that of whoever shares it.
 */
export async function spawnTerminal(
  [file, ...args]: readonly [string, ...string[]],
  env: Environment,
): Promise<SharedTerminal> {
  const child = await spawnInTerminal(file, args, {
    env: Object.fromEntries(Object.entries(env).filter((entry): entry is [string, string] => entry[1] !== undefined)),
    cwd: process.cwd(),
    // Bytes, and not text it decoded.
    encoding: null,
  });
  const unread = new Unread((room) => void (room ? child.resume() : child.pause()));
  child.onData((data) => unread.add(data as unknown as Uint8Array));
  const input = new TerminalInput(child, getLogger("provide.uterm.cli"));
  input.open();
  let alive = true;
  const exited = new Promise<void>((resolve) => {
    child.onExit(() => {
      alive = false;
      input.close();
      unread.end();
      resolve();
    });
  });
  return {
    read: (size) => unread.read(size),
    write: async (data) => input.add(data),
    writeLocal: async (data) => input.add(data),
    async close() {
      if (!alive) {
        // Its number may be somebody else's by now.
        return;
      }
      child.kill();
      // On macOS no program ends before its terminal was read, whatever kills it.
      unread.neverWait();
      const late = setTimeout(() => child.kill("SIGKILL"), HANG_UP_MS);
      await exited;
      clearTimeout(late);
    },
  };
}

/** The byte of Ctrl-C, which in raw mode is one like any other. */
const CTRL_C = 0x03;

/**
 * The terminal the command runs in: what is typed there is shown to viewers,
 * and what they type here.
 *
 * Ctrl-C ends it, as it says on the screen. In the reference it is sent to the
 * viewers like any other key, so that nothing on the keyboard ends it.
 */
export class LocalTerminal implements SharedTerminal {
  readonly #input: ReadStream;
  readonly #output: WriteStream;
  readonly #unread: Unread;
  readonly #stopped: () => void;
  #raw = false;
  readonly #typed = (data: Buffer): void => {
    const end = data.indexOf(CTRL_C);
    if (end !== 0) {
      this.#unread.add(end === -1 ? data : data.subarray(0, end));
    }
    if (end !== -1) {
      this.#unread.end();
      this.#stopped();
    }
  };
  readonly #ended = (): void => this.#unread.end();

  /** @param stopped Told when somebody here presses Ctrl-C. */
  constructor(input: ReadStream, output: WriteStream, stopped: () => void) {
    this.#input = input;
    this.#stopped = stopped;
    this.#output = output;
    this.#unread = new Unread((room) => void (room ? input.resume() : input.pause()));
  }

  /** Take each key as it is typed, from now on. */
  start(): void {
    this.#raw = true;
    this.#input.setRawMode(true);
    this.#input.on("data", this.#typed).once("end", this.#ended).once("error", this.#ended);
    this.#input.resume();
  }

  read(size: number): Promise<Uint8Array> {
    return this.#unread.read(size);
  }

  write(data: Uint8Array): Promise<void> {
    return this.writeLocal(data);
  }

  async writeLocal(data: Uint8Array): Promise<void> {
    await new Promise<void>((resolve, reject) => {
      this.#output.write(data, (error) => (error ? reject(error) : resolve()));
    });
  }

  async close(): Promise<void> {
    if (!this.#raw) {
      return;
    }
    this.#raw = false;
    this.#input.off("data", this.#typed).off("end", this.#ended).off("error", this.#ended);
    this.#input.setRawMode(false);
    // Or the command would go on waiting for a key.
    this.#input.pause();
    this.#unread.end();
  }
}
