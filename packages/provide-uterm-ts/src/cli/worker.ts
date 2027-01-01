//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Local worker and raw console attachment commands. */
import { closeSync, constants, fstatSync, openSync, readSync } from "node:fs";
import type { Socket } from "node:net";
import { parseArgs } from "node:util";
import { attachWorker, startWorker, validateSocketPath, validateWorker } from "../worker/index.ts";
import { type Command, type Console, parsed, UsageError } from "./command.ts";
import { stopSignal, whenStopped } from "./tunnel-common.ts";

const socketOptions = { socket: { type: "string" } } as const;
const workerOptions = {
  ...socketOptions,
  id: { type: "string" },
  server: { type: "string" },
  "token-file": { type: "string" },
} as const;

function flags(args: readonly string[], options: Command["options"]): Record<string, string | undefined> {
  try {
    const { tokens } = parseArgs({ args: [...args], options, tokens: true });
    const values: Record<string, string> = Object.create(null);
    for (const arg of tokens) {
      if (arg.kind !== "option" || !arg.value || Object.hasOwn(values, arg.name)) throw new Error();
      values[arg.name] = arg.value;
    }
    return values;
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
  usage: "usage: uterm-ts worker --id NAME --socket PATH [--server URL] [--token-file FILE] -- CMD [ARGS...]",
  options: workerOptions,
  async run(argv, { until }) {
    const split = argv.indexOf("--");
    if (split < 0) throw new UsageError("expected -- before the command");
    const values = flags(argv.slice(0, split), workerOptions);
    const file = values["token-file"];
    if (file && !values.server) throw new UsageError("--token-file requires --server");
    const options = {
      argv: argv.slice(split + 1),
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
export async function attachConsole(socket: Socket, { input, output }: Console, signal: AbortSignal): Promise<boolean> {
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
    if (detached) return;
    const stop = data.indexOf(0x1d);
    const bytes = stop < 0 ? data : data.subarray(0, stop);
    if (bytes.length && !socket.write(bytes)) input.pause();
    if (stop >= 0) detach();
  };
  const onData = (data: Buffer) => {
    if (!output.write(data)) socket.pause();
    if (seen) return;
    // Receipt of the first repaint means the worker accepted this viewer.
    seen = true;
    input.once("end", detach).on("error", ioError).on("data", onInput);
    if (input.readableEnded) detach();
    else input.resume();
  };
  const resumeInput = () => {
    if (!detached) input.resume();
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
    forget();
    socket.off("data", onData).off("drain", resumeInput).destroy();
    output.off("drain", resumeOutput).off("error", ioError);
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
  usage: "usage: uterm-ts attach --socket PATH",
  options: socketOptions,
  async run(argv, { terminal, until, say }) {
    const path = flags(argv, socketOptions).socket ?? "";
    parsed(() => validateSocketPath(path));
    const console = terminal();
    const signal = stopSignal(until);
    if (await attachConsole(await attachWorker(path), console, signal)) {
      say("worker disconnected (program ended or viewer fell behind)");
    }
    return 0;
  },
};
