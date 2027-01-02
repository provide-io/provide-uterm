//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A caller-owned PTY that outlives local attachments and hub transports. */
import { isAbsolute } from "node:path";
import { type Snapshot, TerminalEmulator } from "../emulator/index.ts";
import { validateColours, type TerminalColours } from "../emulator/interactive-stream.ts";
import { childEnvironment } from "../pty/environment.ts";
import { INPUT_CAP, TerminalInput } from "../pty/node-backend.ts";
import { spawnInTerminal } from "../pty/spawn.ts";
import { getLogger } from "../telemetry/index.ts";
import { connectHub, validateServer } from "./hub.ts";
import { listenLocal, validateSocketPath } from "./local.ts";

import { validateSize } from "./wire.ts";

export interface WorkerOptions extends TerminalColours {
  id: string;
  socketPath: string;
  argv: readonly string[];
  server?: string | undefined;
  token?: string | undefined;
  signal?: AbortSignal | undefined;
  cols?: number;
  rows?: number;
  cwd?: string | undefined;
  env?: Readonly<Record<string, string>>;
  /** Stateful filters may retain text across reads. This only affects what reaches the hub. */
  remoteOutput?: (text: string) => string;
}

export interface PersistentWorker {
  readonly pid: number;
  readonly done: Promise<void>;
  /** Is a local viewer attached? This is independent of the network connection. */
  readonly attached: boolean;
  readonly exitCode: number | null;
  prompt(text: string, timeoutMs?: number): Promise<string | null>;
  onAttachmentChange(listener: (attached: boolean) => void): () => void;
  snapshot(): Snapshot;
  send(data: string | Uint8Array): void;
  resize(cols: number, rows: number): void;
  shutdown(): Promise<void>;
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
  validateColours(options);
  validateSize(options.cols ?? 80, options.rows ?? 24);
  if (options.cwd !== undefined && (!isAbsolute(options.cwd) || options.cwd.includes("\0")))
    throw new RangeError("worker cwd must be an absolute path");
  for (const [key, value] of Object.entries(options.env ?? {})) {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(key) || typeof value !== "string" || value.includes("\0"))
      throw new RangeError("invalid worker environment");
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
  const { cols = 80, rows = 24, cwd, remoteOutput } = options;
  const env = { ...childEnvironment(process.env), ...options.env };
  // Only the unfiltered screen owns the PTY. Batch replies with their read.
  let replies = "";
  const screen = new TerminalEmulator({
    cols,
    rows,
    receiveEncoding: "utf-8",
    interactive: true,
    foreground: options.foreground,
    background: options.background,
    onReply: (response) => {
      replies += response;
    },
  });
  const remote = remoteOutput
    ? new TerminalEmulator({ cols, rows, receiveEncoding: "utf-8", interactive: true })
    : screen;
  const local = await listenLocal(socketPath, () => screen.ansiRepaint());
  const spawn = async () => {
    signal?.throwIfAborted();
    return spawnInTerminal(program, args, {
      cols: screen.cols,
      rows: screen.rows,
      encoding: null,
      env,
      ...(cwd === undefined ? {} : { cwd }),
    });
  };
  const child = await spawn().catch(async (error) => {
    await local.close();
    throw error;
  });
  const input = new TerminalInput(child, getLogger("provide.uterm.worker"));
  let hub: ReturnType<typeof connectHub> | undefined;
  let exitCode: number | null = null;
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
  function resize(width: number, height: number): void {
    validateSize(width, height);
    if (stopping) throw new Error("worker closed");
    child.resize(width, height);
    screen.resize(width, height);
    if (remote !== screen) remote.resize(width, height);
  }
  function send(data: string | Uint8Array): void {
    if (stopping) throw new Error("worker closed");
    if (Buffer.byteLength(data) > INPUT_CAP) throw new RangeError("worker input too large");
    input.add(typeof data === "string" ? Buffer.from(data) : data);
  }
  function forward(text: string, live = text): void {
    if (!text) return;
    if (remoteOutput) {
      let filtered: string;
      try {
        filtered = remoteOutput(text);
      } catch {
        return;
      }
      if (typeof filtered !== "string" || Buffer.byteLength(filtered) > INPUT_CAP) return;
      const output = remote.process(Buffer.from(filtered));
      if (output) hub?.output(remote.restoredPrimary ? output + remote.ansiRepaint() : output);
    } else hub?.output(live);
  }
  child.onData((chunk) => {
    // node-pty with encoding:null delivers Buffers despite its string declaration.
    const bytes = Buffer.from(chunk);
    const data = screen.process(bytes);
    if (replies) {
      if (!stopping) input.add(Buffer.from(replies));
      replies = "";
    }
    const live = screen.restoredPrimary ? data + screen.ansiRepaint() : data;
    if (live) local.write(Buffer.from(live));
    forward(data, live);
  });
  child.onExit((event) => {
    exitCode = event?.signal ? 128 + event.signal : (event?.exitCode ?? 0);
    stopping = true;
    clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
    input.close();
    const tail = screen.finish();
    if (tail) local.write(Buffer.from(tail));
    forward(tail);
    hub?.close();
    void local.close().then(finish);
  });
  input.open();
  local.start(send, resize);
  if (server !== undefined) {
    try {
      hub = connectHub(id, server, token, {
        async send(data) {
          send(data);
        },
        async setSize(cols, rows) {
          resize(cols, rows);
        },
        // The hub arbitrates input. A PTY keeps executing during a takeover.
        async setHijacked() {},
        async requestStep() {},
        getSnapshot() {
          return { ...remote.getSnapshot(), ansi_repaint: remote.ansiRepaint() };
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
  const shutdown = () => {
    stop();
    return done;
  };
  return {
    pid: child.pid,
    get exitCode() {
      return exitCode;
    },
    onAttachmentChange: local.onAttachmentChange,
    prompt: (text, timeoutMs = 10000) => local.prompt(text, screen.cols, timeoutMs),
    done,
    resize,
    send,
    shutdown,
    close: shutdown,
    snapshot: () => screen.getSnapshot(),
    get attached() {
      return local.attached;
    },
  };
}
