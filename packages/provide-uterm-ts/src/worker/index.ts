//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A caller-owned PTY that outlives local attachments and hub transports. */
import { TerminalEmulator } from "../emulator/index.ts";
import { childEnvironment } from "../pty/environment.ts";
import { TerminalInput } from "../pty/node-backend.ts";
import { spawnInTerminal } from "../pty/spawn.ts";
import { getLogger } from "../telemetry/index.ts";
import { connectHub, validateServer } from "./hub.ts";
import { listenLocal, validateSocketPath } from "./local.ts";

export { attachWorker, validateSocketPath } from "./local.ts";

export interface WorkerOptions {
  id: string;
  socketPath: string;
  argv: readonly string[];
  server?: string | undefined;
  token?: string | undefined;
  signal?: AbortSignal | undefined;
}

export interface PersistentWorker {
  readonly pid: number;
  readonly done: Promise<void>;
  close(): Promise<void>;
}

export function validateWorker(options: WorkerOptions): void {
  const { argv, id, socketPath, server, token } = options;
  if (typeof id !== "string" || !/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}$/.test(id))
    throw new RangeError("invalid worker id");
  if (!Array.isArray(argv) || !argv[0] || argv.length > 4096)
    throw new RangeError("expected a worker command and at most 4096 arguments including the program");
  for (const arg of argv) {
    if (typeof arg !== "string" || arg.includes("\0") || Buffer.byteLength(arg) >= 131072)
      throw new RangeError("invalid worker argument or argument exceeds 131071 UTF-8 bytes");
  }
  validateSocketPath(socketPath);
  validateServer(server, token);
}

/** Start a process directly. The local attachment is independent of the remote lease. */
export async function startWorker(options: WorkerOptions): Promise<PersistentWorker> {
  validateWorker(options);
  const { socketPath, id, server, token, signal } = options;
  const [program, ...args] = options.argv as readonly [string, ...string[]];
  signal?.throwIfAborted();
  const screen = new TerminalEmulator({ cols: 80, rows: 24, receiveEncoding: "utf-8" });
  const local = await listenLocal(socketPath, () => screen.ansiScreen());
  const spawn = async () => {
    signal?.throwIfAborted();
    return spawnInTerminal(program, args, {
      cols: screen.cols,
      rows: screen.rows,
      encoding: null,
      env: childEnvironment(process.env),
    });
  };
  const child = await spawn().catch(async (error) => {
    await local.close();
    throw error;
  });
  const input = new TerminalInput(child, getLogger("provide.uterm.worker"));
  let hub: ReturnType<typeof connectHub> | undefined;
  let stopping = false;
  let timer: NodeJS.Timeout | undefined;
  let finish: () => void;
  const done = new Promise<void>((resolve) => {
    finish = resolve;
  });
  function stop(): void {
    if (stopping) return;
    stopping = true;
    input.close();
    child.kill();
    timer = setTimeout(() => child.kill("SIGKILL"), 1000);
  }
  child.onData((chunk) => {
    // node-pty with encoding:null delivers Buffers despite its string declaration.
    const bytes = Buffer.from(chunk);
    const data = screen.process(bytes);
    local.write(bytes);
    hub?.output(data);
  });
  child.onExit(() => {
    stopping = true;
    clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
    input.close();
    hub?.output(screen.finish());
    hub?.close();
    void local.close().then(finish);
  });
  input.open();
  local.start((data) => {
    if (!stopping) input.add(data);
  });
  if (server !== undefined) {
    try {
      hub = connectHub(id, server, token, {
        async send(data) {
          if (!stopping) input.add(Buffer.from(data));
        },
        async setSize(cols, rows) {
          if (stopping || cols > 512 || rows > 256) return;
          child.resize(cols, rows);
          screen.resize(cols, rows);
        },
        // The hub arbitrates input. A PTY keeps executing during a takeover.
        async setHijacked() {},
        async requestStep() {},
        getSnapshot() {
          return { ...screen.getSnapshot() };
        },
      });
    } catch (error) {
      stop();
      await done;
      throw error;
    }
  }
  signal?.addEventListener("abort", stop, { once: true });
  if (signal?.aborted) stop();
  return {
    pid: child.pid,
    done,
    close() {
      stop();
      return done;
    },
  };
}
