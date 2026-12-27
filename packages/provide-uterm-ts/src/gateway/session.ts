//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * One client of a gateway, on a WebSocket upstream.
 *
 * Port of `_run_gateway_session` and its pumps in the Python module
 * `provide.uterm.gateway._gateway`. A WebSocket that drops is replaced, and the
 * session on it claimed again with the token the upstream gave out for it. One
 * that the upstream closed on purpose is not.
 */

import { on, once } from "node:events";
import { WebSocket } from "ws";
import { applyColorModeBytes, type ColorMode } from "../colors/index.ts";
import { encodeTerminalData } from "../control-channel/index.ts";
import { WS_OPEN_TIMEOUT } from "../defaults/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger } from "../telemetry/index.ts";
import { keepAlive } from "../transports/keep-alive.ts";
import { applyRedirect, openingFrames, type ResumeToken, type TextEncoding, UpstreamDecoder } from "./upstream.ts";
import { DEFAULT_MAX_PAYLOAD_BYTES } from "./ws-server.ts";

/** A client, whatever it speaks. */
export interface GatewayClient {
  /** What it types next, or nothing once it has gone. Only asked again when it has answered. */
  read(): Promise<Uint8Array | undefined>;
  /** Show it `data`. Resolves when it has room for more, and rejects once it has gone. */
  write(data: Uint8Array): Promise<void>;
}

/** What a session may use. */
export interface SessionLimits {
  /** WebSockets in a row that drop before the session is given up. */
  maxReconnects: number;
  /** The wait before each new one. */
  reconnectDelayMs: number;
  /** Redirects that are followed. */
  maxRedirects: number;
  /** How long either side may take over one message. */
  writeTimeoutMs: number;
  /** How long nobody may say anything. */
  idleTimeoutMs: number;
  /** How long the upstream may take over its goodbye. */
  closeTimeoutMs: number;
}

export const DEFAULT_SESSION_LIMITS: Readonly<SessionLimits> = {
  maxReconnects: 12,
  reconnectDelayMs: 3000,
  maxRedirects: 5,
  writeTimeoutMs: 30_000,
  idleTimeoutMs: 60 * 60 * 1000,
  closeTimeoutMs: 1000,
};

/** How a session is carried upstream. */
export interface SessionOptions {
  /** The colours that what is shown is reduced to. */
  colorMode?: ColorMode | undefined;
  /** What the text of the upstream is. */
  textEncoding?: TextEncoding | undefined;
  limits?: Partial<SessionLimits> | undefined;
}

/** Messages that wait for the client before the upstream has to. */
const MAX_WAITING_MESSAGES = 16;

const NORMAL_CLOSURE = 1000;

/** In dim cyan at the bottom of the screen, with the cursor put back. */
const RECONNECTING = Buffer.from("\x1b7\x1b[999;1H\x1b[2;36m* reconnecting...\x1b[0m\x1b8");
const RESUMED = Buffer.from("\r\n[Session resumed]\r\n");

/** Why one WebSocket is done with. */
type End =
  /** The client left or takes nothing, or nobody said anything for too long. */
  | { over: string }
  /** The client is sent elsewhere. */
  | { redirect: string }
  /** The WebSocket closed, or never opened. */
  | { closed: number };

const CLIENT_GONE: End = { over: "client gone" };

/** Settles as `work` does, and rejects when that takes too long. */
async function within<T>(work: Promise<T>, ms: number): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error("timed out")), ms);
  });
  try {
    return await Promise.race([work, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** Resolves never: one of several that are waited for has nothing to say. */
const never = () => new Promise<never>(() => undefined);

/**
 * What the client types, read one piece ahead.
 *
 * It outlives any one WebSocket: what was read while there was none is for the
 * next.
 */
class Input {
  readonly #client: GatewayClient;
  #next: Promise<Uint8Array | undefined> | undefined;

  constructor(client: GatewayClient) {
    this.#client = client;
  }

  /** What comes next, which stays there until it is taken. */
  peek(): Promise<Uint8Array | undefined> {
    this.#next ??= this.#client.read().catch(() => undefined);
    return this.#next;
  }

  take(): void {
    this.#next = undefined;
  }

  /** Resolves when the client has gone, as far as one piece ahead can tell. */
  async gone(): Promise<End> {
    return (await this.peek()) === undefined ? CLIENT_GONE : never();
  }
}

/** One session. */
class Session {
  readonly #client: GatewayClient;
  readonly #input: Input;
  readonly #options: SessionOptions;
  readonly #limits: SessionLimits;
  #token: ResumeToken | undefined;

  constructor(client: GatewayClient, options: SessionOptions) {
    this.#client = client;
    this.#input = new Input(client);
    this.#options = options;
    this.#limits = { ...DEFAULT_SESSION_LIMITS, ...options.limits };
  }

  /** Have the session, and say why it ended. */
  async run(url: string): Promise<string> {
    const { maxReconnects, maxRedirects } = this.#limits;
    let current = url;
    let dropped = 0;
    let redirects = 0;
    for (;;) {
      const end = await this.#converse(current);
      if ("over" in end) {
        return end.over;
      }
      if ("redirect" in end) {
        const target = applyRedirect(current, end.redirect);
        redirects += 1;
        if (target === undefined || redirects > maxRedirects) {
          return target === undefined ? "redirect refused" : "too many redirects";
        }
        current = target;
        dropped = 0;
        continue;
      }
      if (end.closed === NORMAL_CLOSURE) {
        return "closed by the upstream";
      }
      dropped += 1;
      if (dropped > maxReconnects) {
        return "upstream lost";
      }
      if (!(await this.#waitToReconnect())) {
        return "client gone";
      }
    }
  }

  /** Say that the WebSocket has gone, and wait. False when the client leaves. */
  async #waitToReconnect(): Promise<boolean> {
    let timer: NodeJS.Timeout | undefined;
    const waited = new Promise<boolean>((resolve) => {
      timer = setTimeout(() => resolve(true), this.#limits.reconnectDelayMs);
    });
    const left = this.#write(RECONNECTING).then(
      () => this.#input.gone().then(() => false),
      () => false,
    );
    return Promise.race([waited, left]).finally(() => clearTimeout(timer));
  }

  #write(data: Uint8Array): Promise<void> {
    // One that does not read is as good as gone.
    return within(this.#client.write(data), this.#limits.writeTimeoutMs);
  }

  /** Have the session on one WebSocket, until that is over. */
  async #converse(url: string): Promise<End> {
    const { idleTimeoutMs, closeTimeoutMs } = this.#limits;
    const ws = new WebSocket(url, {
      handshakeTimeout: WS_OPEN_TIMEOUT * 1000,
      maxPayload: DEFAULT_MAX_PAYLOAD_BYTES,
      perMessageDeflate: false,
      // Said out loud, since the environment can lower the default.
      rejectUnauthorized: true,
    });
    // Followed by a close, which says how it ended.
    ws.on("error", (error) =>
      getLogger("provide.uterm.gateway").debug({ error: diagnosticCode(error) }, "gateway_ws_error"),
    );
    const closed = new Promise<number>((resolve) => {
      ws.once("close", resolve);
    });
    const messages = on(ws, "message", {
      close: ["close"],
      highWaterMark: MAX_WAITING_MESSAGES,
      lowWaterMark: 1,
    }) as AsyncIterableIterator<[Buffer, boolean]>;
    let idle: NodeJS.Timeout | undefined;
    const quiet = new Promise<End>((resolve) => {
      idle = setTimeout(() => resolve({ over: "idle" }), idleTimeoutMs);
    });
    const talk = async (): Promise<End> => {
      await once(ws, "open");
      keepAlive(ws);
      const said = () => idle?.refresh();
      return Promise.race([this.#sendTyped(ws, said), this.#showSent(messages, said, closed)]);
    };
    try {
      return await Promise.race([talk().catch(async () => ({ closed: await closed })), this.#input.gone(), quiet]);
    } finally {
      clearTimeout(idle);
      // Its answer to the close is behind what nobody reads any more.
      ws.resume();
      ws.close(NORMAL_CLOSURE);
      await within(closed, closeTimeoutMs).catch(() => ws.terminate());
    }
  }

  /** Send what the client types. */
  async #sendTyped(ws: WebSocket, said: () => void): Promise<End> {
    const send = (text: string) =>
      within(
        new Promise<void>((resolve, reject) => {
          ws.send(text, (error) => (error ? reject(error) : resolve()));
        }),
        this.#limits.writeTimeoutMs,
      );
    try {
      for (const frame of openingFrames(this.#token)) {
        await send(frame);
      }
      for (;;) {
        const typed = await this.#input.peek();
        if (typed === undefined) {
          return CLIENT_GONE;
        }
        if (ws.readyState !== WebSocket.OPEN) {
          // It is for the next one.
          return never();
        }
        this.#input.take();
        said();
        await send(encodeTerminalData(Buffer.from(typed).toString("latin1")));
      }
    } catch {
      // It has gone or takes nothing, and that is told by its end.
      ws.terminate();
      return never();
    }
  }

  /** Show what the upstream sends. */
  async #showSent(messages: AsyncIterable<[Buffer, boolean]>, said: () => void, closed: Promise<number>): Promise<End> {
    const { colorMode = "passthrough", textEncoding = "latin-1" } = this.#options;
    const decoder = new UpstreamDecoder(textEncoding);
    for await (const [data, binary] of messages) {
      said();
      for (const event of this.#read(decoder, binary ? data : data.toString("utf8"))) {
        if (event.type === "redirect") {
          return { redirect: event.path };
        }
        if (event.type === "token") {
          this.#token = event.token;
        } else if (event.type === "resume_failed") {
          this.#token = undefined;
        } else {
          const shown = event.type === "resumed" ? RESUMED : applyColorModeBytes(event.bytes, colorMode);
          try {
            await this.#write(shown);
          } catch {
            return CLIENT_GONE;
          }
        }
      }
    }
    return { closed: await closed };
  }

  #read(decoder: UpstreamDecoder, message: string | Uint8Array) {
    try {
      return decoder.read(message);
    } catch {
      // Malformed. The next one may be fine.
      return [];
    }
  }
}

/** Have the session of `client` at `url`, until one of them has had enough of it. */
export async function runGatewaySession(
  client: GatewayClient,
  url: string,
  options: SessionOptions = {},
): Promise<void> {
  const why = await new Session(client, options).run(url);
  getLogger("provide.uterm.gateway").debug({ why }, "gateway_session_ended");
}
