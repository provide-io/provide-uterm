//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Local worker and raw console attachment commands. */
import { closeSync, constants, fstatSync, openSync, readSync } from "node:fs";
import type { Socket } from "node:net";
import { parseArgs } from "node:util";
import {
  attachWorker,
  encodeLocalResize,
  LocalOutput,
  startWorker,
  validateSize,
  validateSocketPath,
  validateWorker,
} from "../worker/index.ts";
import { type Command, type Console, parsed, UsageError } from "./command.ts";
import { stopSignal, whenStopped } from "./tunnel-common.ts";

const socketOptions = { socket: { type: "string" }, cols: { type: "string" }, rows: { type: "string" } } as const;
const workerOptions = {
  ...socketOptions,
  cols: { type: "string", default: "80" },
  rows: { type: "string", default: "24" },
  foreground: { type: "string" },
  background: { type: "string" },
  cwd: { type: "string" },
  env: { type: "string", multiple: true },
  id: { type: "string" },
  server: { type: "string" },
  "token-file": { type: "string" },
} as const;

function flags(args: readonly string[], options: Command["options"]) {
  try {
    const { tokens } = parseArgs({ args: [...args], options, tokens: true });
    const values: Record<string, string | undefined> = Object.create(null);
    const env: Record<string, string> = Object.create(null);
    for (const arg of tokens) {
      if (arg.kind !== "option" || !arg.value || Object.hasOwn(values, arg.name)) throw new Error();
      if (arg.name === "env") {
        const split = arg.value.indexOf("=");
        const key = arg.value.slice(0, split);
        if (split < 1 || Object.hasOwn(env, key)) throw new Error();
        env[key] = arg.value.slice(split + 1);
      } else values[arg.name] = arg.value;
    }
    const { cols, rows } = values;
    const size = (n: string) => (/^\d+$/.test(n) ? Number(n) : NaN);
    if (options === socketOptions && (cols === undefined) !== (rows === undefined)) throw new Error();
    const width = size(cols ?? "80");
    const height = size(rows ?? "24");
    validateSize(width, height);
    return { values, env, cols: width, rows: height };
  } catch {
    // Do not repeat an invalid argument that may contain a bearer token.
    throw new UsageError("expected distinct worker options with values");
  }
}

export function readBearer(path: string): string {
  const file = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(file);
    if (!stat.isFile() || !stat.size || stat.size > 8194) throw new Error("invalid worker token file");
    const bytes = Buffer.alloc(stat.size);
    if (readSync(file, bytes) !== bytes.length) throw new Error("incomplete worker token file");
    return bytes.toString().replace(/\r?\n$/, "");
  } finally {
    closeSync(file);
  }
}

export const WORKER: Command = {
  usage:
    "usage: uterm-ts worker --id NAME --socket PATH [--server URL] [--token-file FILE] [--cols COLS] [--rows ROWS] [--foreground #RRGGBB] [--background #RRGGBB] [--cwd DIR] [--env NAME=value] -- CMD [ARGS...]",
  options: workerOptions,
  async run(argv, { until }) {
    const split = argv.indexOf("--");
    if (split < 0) throw new UsageError("expected -- before the command");
    const { values, cols, rows, env } = flags(argv.slice(0, split), workerOptions);
    const file = values["token-file"];
    if (file && !values.server) throw new UsageError("--token-file requires --server");
    const options = {
      argv: argv.slice(split + 1),
      cols,
      rows,
      env,
      foreground: values.foreground,
      background: values.background,
      cwd: values.cwd,
      id: values.id ?? "",
      socketPath: values.socket ?? "",
      server: values.server,
      token: file ? readBearer(file) : undefined,
    };
    parsed(() => validateWorker(options));
    const signal = stopSignal(until);
    try {
      const worker = await startWorker({ ...options, signal });
      await worker.done;
    } catch (error) {
      if (!signal.aborted) throw error;
    }
    return 0;
  },
};

/** Ctrl+] ends only this attachment, even when it arrives in a larger read. */
export async function attachConsole(
  socket: Socket,
  { input, output }: Console,
  signal: AbortSignal,
  initial?: Buffer,
): Promise<boolean> {
  const wasRaw = input.isRaw === true;
  const wasFlowing = input.readableFlowing;
  let seen = false;
  let detached = false;
  function detach() {
    detached = true;
    socket.end();
    input.pause();
  }
  const onInput = (data: Buffer) => {
    if (detached || decoder.consume(data)) return;
    const stop = data.indexOf(0x1d);
    const bytes = stop < 0 ? data : data.subarray(0, stop);
    if (bytes.length && !socket.write(bytes)) input.pause();
    if (stop >= 0) detach();
  };
  let pendingSize: Buffer | undefined;
  function sendSize(size: Buffer) {
    if (socket.writableNeedDrain) pendingSize = size;
    else if (!socket.write(size)) input.pause();
  }
  function windowChanged() {
    if (output.columns > 0 && output.rows > 0 && !detached)
      sendSize(encodeLocalResize(Math.min(output.columns, 512), Math.min(output.rows, 256)));
  }
  // Push once per TTY attachment. Child pushes are normalized to sets.
  const inputModes = "1;9;1000;1002;1003;1004;1005;1006;1015;1016;2004";
  const modes = `\x1b[?7;25;${inputModes}`;
  let saved = false;
  const decoder = new LocalOutput(
    (data) => {
      const save = output.isTTY && !saved;
      if (save) saved = true;
      if (!output.write(save ? Buffer.concat([Buffer.from(`${modes}s\x1b[>0u`), data]) : data)) socket.pause();
    },
    (data) => {
      if (!socket.write(data)) input.pause();
    },
  );
  const onData = (data: Buffer) => {
    try {
      decoder.feed(data);
    } catch {
      socket.destroy(new Error("invalid worker output"));
      return;
    }
    if (seen) return;
    // Receipt of the first repaint means the worker accepted this viewer.
    seen = true;
    if (initial) sendSize(initial);
    else if (output.isTTY) windowChanged();
    if (output.isTTY) output.on("resize", windowChanged);
    input.once("end", detach).on("error", ioError).on("data", onInput);
    if (input.readableEnded) detach();
    else if (!socket.writableNeedDrain) input.resume();
  };
  const resumeInput = () => {
    if (detached) return;
    if (pendingSize) {
      const latest = pendingSize;
      pendingSize = undefined;
      sendSize(latest);
    }
    if (!socket.writableNeedDrain) input.resume();
  };
  const resumeOutput = () => socket.resume();
  const ioError = (error: Error) => socket.destroy(error);
  const forget = whenStopped(signal, () => socket.destroy());
  try {
    if (input.isTTY) input.setRawMode(true);
    await new Promise<void>((resolve, reject) => {
      socket.once("error", reject);
      socket.once("close", () => resolve());
      socket.on("data", onData).on("drain", resumeInput);
      output.on("drain", resumeOutput).on("error", ioError);
    });
    if (!seen && !signal.aborted) throw new Error("worker is busy or unavailable");
    return seen && !signal.aborted && !detached;
  } finally {
    decoder.close();
    if (saved && !output.destroyed && !output.writableEnded) {
      // Reset to a usable shell on terminals without private-mode save/restore.
      output.write(`\x1b[?1049l\x1b[0m\x1b[<u\x1b[>4;0m\x1b[?${inputModes}l\x1b[?7h\x1b[?25h${modes}r`);
    }
    forget();
    socket.off("data", onData).off("drain", resumeInput).destroy();
    output.off("drain", resumeOutput).off("error", ioError).off("resize", windowChanged);
    input.off("data", onInput).off("error", ioError).off("end", detach);
    if (input.isTTY) input.setRawMode(wasRaw);
    if (wasFlowing === true) input.resume();
    else {
      input.pause();
      // A pipe can keep Node alive after Ctrl+] until its writer closes.
      // Release only the standalone console's handle, never an SDK caller's stream.
      if (input === process.stdin) input.unref?.();
    }
  }
}

export const ATTACH: Command = {
  usage: "usage: uterm-ts attach --socket PATH [--cols COLS --rows ROWS]",
  options: socketOptions,
  async run(argv, { terminal, until, say }) {
    const { values, cols, rows } = flags(argv, socketOptions);
    const path = values.socket ?? "";
    const initial = values.cols === undefined ? undefined : encodeLocalResize(cols, rows);
    parsed(() => validateSocketPath(path));
    const console = terminal();
    const signal = stopSignal(until);
    if (await attachConsole(await attachWorker(path), console, signal, initial)) {
      say("worker disconnected (program ended or viewer fell behind)");
    }
    return 0;
  },
};
