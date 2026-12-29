//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The deployment that `wrangler.toml` describes, in a workerd of this machine.
 *
 * Nothing here leaves the machine: the identity provider is a server of the
 * test's own, everybody listens on a port the system picks, and what wrangler
 * keeps is in a folder that goes with it.
 */

import { type ChildProcess, spawn } from "node:child_process";
import { mkdir, mkdtemp, readdir, rm, stat, writeFile } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import { createRequire } from "node:module";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { WebSocket } from "ws";
import { ControlFrameDecoder, encodeControlFrame } from "../../control-channel/index.ts";
import { ENV, publicKeys, WORKER_TOKEN } from "../cf-callers.ts";

const LOOPBACK = "127.0.0.1";
const PACKAGE_ROOT = fileURLToPath(new URL("../../..", import.meta.url));
const START_TIMEOUT_MS = 60_000;
const STOP_TIMEOUT_MS = 10_000;
const FRAME_TIMEOUT_MS = 10_000;
/** An object falls asleep when it has done nothing for 10 s, which is after the last frame that anybody saw of it. */
const ASLEEP_TIMEOUT_MS = 30_000;
/** workerd ends the connection behind a socket that an object closed when the object falls asleep. */
const GONE_TIMEOUT_MS = 30_000;
const POLL_MS = 25;

/** Where workerd keeps what an object stores, named for the object's id. */
const OBJECT_DATABASE = /(^|\/)do\/.*\/[0-9a-f]{64}\.sqlite$/;

/** The files that the deployment serves, in the place of a build that may not be there. */
const FRONTEND: Record<string, string> = {
  "vite-manifest.json": JSON.stringify({ "src/main.tsx": { file: "assets/main-1.js", css: ["assets/main-1.css"] } }),
  "hijack.html": "<script type='module' src='./assets/hijack-1.js'></script>",
  "assets/hijack-1.js": "hijack();",
  "assets/main-1.js": "main();",
  "assets/main-1.css": "main {}",
};

/** Write those files to a folder. */
async function writeFrontend(folder: string): Promise<string> {
  await mkdir(join(folder, "assets"), { recursive: true });
  await Promise.all(Object.entries(FRONTEND).map(([name, text]) => writeFile(join(folder, name), text)));
  return folder;
}

/** What a message of a socket holds, as {@link Peer.next} hands it out. */
export type Frame = Record<string, unknown>;

/** Wait for something, but not for ever. */
async function until<T>(
  what: string,
  timeoutMs: number,
  look: () => T | undefined | Promise<T | undefined>,
): Promise<T> {
  const deadline = performance.now() + timeoutMs;
  for (;;) {
    const found = await look();
    if (found !== undefined) {
      return found;
    }
    if (performance.now() > deadline) {
      throw new Error(`waited in vain for ${what}`);
    }
    await sleep(POLL_MS);
  }
}

/** One end of a WebSocket to the deployment. */
export class Peer {
  readonly #socket: WebSocket;
  readonly #decoder = new ControlFrameDecoder();
  readonly #frames: Frame[] = [];
  /** What came in bytes, which is what the agent of a tunnel is sent. */
  readonly bytes: Buffer[] = [];
  /** How the socket was closed, once it was. */
  closed: { code: number; reason: string } | undefined;

  constructor(socket: WebSocket) {
    this.#socket = socket;
    socket.on("message", (data, isBinary) => {
      if (isBinary) {
        this.bytes.push(data as Buffer);
        return;
      }
      for (const chunk of this.#decoder.feed(String(data))) {
        this.#frames.push(chunk.kind === "control" ? chunk.control : { type: "term", data: chunk.data });
      }
    });
    socket.on("close", (code, reason) => {
      this.closed = { code, reason: String(reason) };
    });
  }

  /**
   * The next frame of a type. The ones before it are passed over.
   *
   * @param notBeforeMs - How long nobody will send it, if that is known.
   */
  async next(type: string, notBeforeMs = 0): Promise<Frame> {
    return (await this.upTo(type, notBeforeMs)).at(-1) as Frame;
  }

  /** The next frame of a type, after the ones before it. */
  async upTo(type: string, notBeforeMs = 0): Promise<Frame[]> {
    return await until(`a frame of type ${type}`, notBeforeMs + FRAME_TIMEOUT_MS, () => {
      const at = this.#frames.findIndex((frame) => frame.type === type);
      if (at < 0 && this.closed !== undefined) {
        throw new Error(`the socket was closed with ${this.closed.code} before a frame of type ${type}`);
      }
      return at < 0 ? undefined : this.#frames.splice(0, at + 1);
    });
  }

  /** Every frame that has arrived and was not taken. */
  rest(): Frame[] {
    return this.#frames.splice(0);
  }

  /** The next message in bytes. */
  async nextBytes(): Promise<Buffer> {
    return await until("a message in bytes", FRAME_TIMEOUT_MS, () => this.bytes.shift());
  }

  say(message: string | Uint8Array | Frame): void {
    const isRaw = typeof message === "string" || message instanceof Uint8Array;
    this.#socket.send(isRaw ? message : encodeControlFrame(message));
  }

  /** Send a message in as many fragments, and wait for something before the last. */
  async sayInFragments(message: string | Uint8Array, count: number, beforeTheLast: () => Promise<void>): Promise<void> {
    const width = Math.ceil(message.length / count);
    for (let at = 0; at < count; at += 1) {
      const isLast = at === count - 1;
      if (isLast) {
        await beforeTheLast();
      }
      this.#socket.send(message.slice(at * width, (at + 1) * width), { fin: isLast });
    }
  }

  /** Close it, and say how the other end answered that. */
  async close(): Promise<{ code: number; reason: string }> {
    this.#socket.close(1000);
    return await this.gone();
  }

  /** Break the connection off without saying so. */
  drop(): void {
    this.#socket.terminate();
  }

  async gone(): Promise<{ code: number; reason: string }> {
    return await until("the end of a socket", GONE_TIMEOUT_MS, () => this.closed);
  }
}

/** How a request to the deployment is made. */
export interface Call {
  method?: string;
  token?: string;
  headers?: Record<string, string>;
  body?: unknown;
}

/** A running deployment. */
export class LocalWorkerd {
  readonly #identityProvider: Server;
  readonly #wrangler: ChildProcess;
  readonly #state: string;
  readonly #peers: Peer[] = [];
  #log = "";
  #origin = "";

  private constructor(identityProvider: Server, wrangler: ChildProcess, state: string) {
    this.#identityProvider = identityProvider;
    this.#wrangler = wrangler;
    this.#state = state;
    for (const stream of [wrangler.stdout, wrangler.stderr]) {
      stream?.on("data", (data) => {
        this.#log += String(data);
      });
    }
  }

  /**
   * Start it, with some of its settings changed.
   *
   * @param script - Another Worker than the one that is deployed, from the
   *   package's root.
   * @param frontend - The folder of a build of the frontend, in the place of one
   *   that is made up.
   */
  static async start(settings: Record<string, string> = {}, script?: string, frontend?: string): Promise<LocalWorkerd> {
    const jwks = JSON.stringify(await publicKeys());
    const identityProvider = createServer((_, response) => {
      response.setHeader("Content-Type", "application/json").end(jwks);
    });
    await new Promise<void>((resolve) => identityProvider.listen(0, LOOPBACK, resolve));
    const { port } = identityProvider.address() as AddressInfo;
    const state = await mkdtemp(join(tmpdir(), "uterm-workerd-"));
    const variables = { ...ENV, JWT_JWKS_URL: `http://${LOOPBACK}:${port}/jwks`, ...settings };
    const wrangler = join(dirname(createRequire(import.meta.url).resolve("wrangler/package.json")), "bin/wrangler.js");
    const child = spawn(
      process.execPath,
      [
        wrangler,
        "dev",
        ...(script === undefined ? [] : [script]),
        "--local",
        ...["--assets", frontend ?? (await writeFrontend(join(state, "frontend")))],
        ...["--ip", LOOPBACK, "--port", "0", "--inspector-port", "0", "--persist-to", state],
        ...["--show-interactive-dev-session", "false"],
        ...Object.entries(variables).flatMap(([name, value]) => ["--var", `${name}:${value}`]),
      ],
      {
        cwd: PACKAGE_ROOT,
        // Its own process group, which is what gets the signal: wrangler is a
        // chain of programs, and the first does not pass one on.
        detached: true,
        stdio: ["ignore", "pipe", "pipe"],
        // Not this process's, which may hold what is nobody's business here.
        env: {
          PATH: process.env.PATH,
          HOME: state,
          TMPDIR: tmpdir(),
          CI: "1",
          CLOUDFLARE_CF_FETCH_ENABLED: "false",
          WRANGLER_SEND_METRICS: "false",
          WRANGLER_SEND_ERROR_REPORTS: "false",
          WRANGLER_REGISTRY_PATH: join(state, "registry"),
          WRANGLER_LOG_PATH: join(state, "logs"),
        },
      },
    );
    const running = new LocalWorkerd(identityProvider, child, state);
    try {
      await running.#ready();
    } catch (error) {
      await running.stop();
      throw error;
    }
    return running;
  }

  async #ready(): Promise<void> {
    this.#origin = await until("wrangler dev", START_TIMEOUT_MS, () => {
      if (this.#wrangler.exitCode !== null) {
        throw new Error(`wrangler dev ended:\n${this.#log}`);
      }
      return /Ready on (http:\/\/[\d.]+:\d+)/.exec(this.#log)?.[1];
    });
  }

  /** The databases of the objects that have been started. */
  async #databases(): Promise<string[]> {
    const files = await readdir(this.#state, { recursive: true });
    return files.filter((name) => OBJECT_DATABASE.test(name)).map((name) => join(this.#state, name));
  }

  /** How many objects have been started. */
  async objects(): Promise<number> {
    return (await this.#databases()).length;
  }

  /**
   * Wait until the object that was started last has fallen asleep.
   *
   * That is seen, and not reckoned: workerd counts from the last thing that the
   * object did, a write to the registry among them, and closes its database when
   * it puts the object away. sqlite then takes away the file for its readers.
   */
  async asleep(): Promise<void> {
    const started = await Promise.all(
      (await this.#databases()).map(async (path) => ({ path, at: (await stat(path)).birthtimeMs })),
    );
    const last = started.reduce((one, other) => (other.at > one.at ? other : one));
    await until("an object to fall asleep", ASLEEP_TIMEOUT_MS, async () =>
      (await stat(`${last.path}-shm`).catch(() => undefined)) === undefined ? true : undefined,
    );
  }

  /** What wrangler and the Worker have written. */
  get log(): string {
    return this.#log;
  }

  get origin(): string {
    return this.#origin;
  }

  async ask(path: string, { method = "GET", token, headers = {}, body }: Call = {}): Promise<Response> {
    return await fetch(`${this.#origin}${path}`, {
      method,
      redirect: "manual",
      headers: {
        ...(body === undefined ? {} : { "Content-Type": "application/json" }),
        ...headers,
        ...(token === undefined ? {} : { Authorization: `Bearer ${token}` }),
      },
      ...(body === undefined ? {} : { body: typeof body === "string" ? body : JSON.stringify(body) }),
    });
  }

  /** Open a socket, or say with which status that was refused. */
  async upgrade(path: string, { token, headers = {} }: Call = {}): Promise<Peer | number> {
    const socket = new WebSocket(`${this.#origin.replace("http", "ws")}${path}`, {
      headers: { ...headers, ...(token === undefined ? {} : { Authorization: `Bearer ${token}` }) },
    });
    const peer = new Peer(socket);
    return await new Promise((resolve, reject) => {
      socket.on("open", () => {
        this.#peers.push(peer);
        resolve(peer);
      });
      socket.on("unexpected-response", (request, response) => {
        response.resume();
        request.destroy();
        resolve(response.statusCode ?? 0);
      });
      socket.on("error", reject);
    });
  }

  /** Open a socket that has to be taken. */
  async connect(path: string, call: Call = {}): Promise<Peer> {
    const peer = await this.upgrade(path, call);
    if (typeof peer === "number") {
      throw new Error(`${path} was refused with ${peer}:\n${this.#log}`);
    }
    return peer;
  }

  /** Connect a session's worker, which is told first that it need not wait. */
  async worker(id: string): Promise<Peer> {
    const peer = await this.connect(`/ws/worker/${id}/term`, { token: WORKER_TOKEN });
    const { action } = await peer.next("control");
    if (action !== "flow_resume") {
      throw new Error(`a worker was told to ${action} first`);
    }
    return peer;
  }

  /** Stop all of it, and leave nothing behind. */
  async stop(): Promise<void> {
    for (const peer of this.#peers) {
      peer.drop();
    }
    for (const signal of ["SIGTERM", "SIGKILL"] as const) {
      const deadline = performance.now() + STOP_TIMEOUT_MS;
      let left = this.#signal(signal);
      while (left && performance.now() < deadline) {
        await sleep(POLL_MS);
        left = this.#signal(0);
      }
      if (!left) {
        break;
      }
    }
    this.#identityProvider.closeAllConnections();
    await new Promise((resolve) => this.#identityProvider.close(resolve));
    await rm(this.#state, { recursive: true, force: true });
  }

  /** Whether anybody was there to get it. macOS refuses when all are dead. */
  #signal(signal: NodeJS.Signals | 0): boolean {
    try {
      process.kill(-(this.#wrangler.pid as number), signal);
      return true;
    } catch {
      return false;
    }
  }
}
