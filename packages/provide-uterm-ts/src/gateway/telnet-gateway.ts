//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A telnet listener that hands each connection to a session upstream.
 *
 * Port of `provide.uterm.gateway._telnet_gateway`. Telnet is plaintext and
 * unauthenticated by nature, so the only thing standing between it and the
 * network is where it is bound: a non-loopback address needs an explicit
 * opt-in, and without one starting the listener is refused rather than
 * quietly exposing a shell.
 *
 * Each connection is negotiated with {@link IacNegotiator} before anything is
 * forwarded, so the upstream session is opened knowing what terminal is at the
 * far end.
 */

import { createServer, type Server, type Socket } from "node:net";
import { getLogger } from "../telemetry/index.ts";
import { portOf } from "../transports/telnet-server.ts";
import { IacNegotiator } from "./iac.ts";
import type { GatewayClient } from "./session.ts";
import { ConnectionLimiter, isLoopbackBind, peerFrom } from "./ssh-policy.ts";
import { telnetLineEnds } from "./upstream.ts";

/** The address a telnet gateway binds to unless told otherwise. */
export const DEFAULT_TELNET_HOST = "127.0.0.1";

/** The port it listens on unless told otherwise. */
export const DEFAULT_TELNET_PORT = 2112;

/** How many clients of a gateway one address may be. */
export const DEFAULT_GATEWAY_CONNECTIONS_PER_IP = 32;

/** How long a client is given to answer the opening questions. */
export const DEFAULT_NEGOTIATE_TIMEOUT_S = 0.4;

/** What a client said about its terminal. */
export interface TelnetDetails {
  /** The colours it shows, when they are known. */
  colormode: string | undefined;
  term: string;
  env: Record<string, string>;
}

/** What a gateway is configured with. */
export interface TelnetGatewayOptions {
  /** Whether to ask the client what it is before anything else. */
  iacNegotiate?: boolean;
  /** How long to wait for an answer. */
  iacNegotiateTimeoutS?: number;
  /**
   * Whether this may listen anywhere but loopback.
   *
   * Telnet carries no authentication and no encryption, so binding it to a
   * routable address puts an unauthenticated shell on the network. Refused
   * unless somebody says, in as many words, that something else is guarding
   * it.
   */
  allowUnauthenticated?: boolean;
  /** How many clients there may be, from one address and in all. */
  maxConnectionsPerIp?: number;
  maxConnections?: number;
  /** Has the session of one client, who is dropped when it is over. */
  serve(client: GatewayClient, details: TelnetDetails): Promise<void>;
}

/**
 * Check a bind address before anything is opened.
 *
 * @throws {Error} When this would put an unauthenticated telnet listener on a
 *   routable address without somebody having said so.
 */
export function assertBindAllowed(host: string, allowUnauthenticated: boolean): void {
  if (!allowUnauthenticated && !isLoopbackBind(host)) {
    throw new Error(
      "refusing to start an unauthenticated telnet gateway on a non-loopback bind address; " +
        "set allowUnauthenticated only when this listener is protected by another access-control layer",
    );
  }
}

/** A running listener. */
export interface RunningTelnetGateway {
  /** The port it actually got, which matters when it was asked for zero. */
  readonly port: number;
  /** How many clients are connected. */
  readonly connections: number;
  /** Stop listening and drop every client. */
  close(): Promise<void>;
}

/** Nothing, shared. */
const NOTHING = new Uint8Array(0);

/** What a client typed before it was served, at most. More ends the questions. */
const MAX_EARLY_BYTES = 64 * 1024;

/** A client on the other end of `socket`, with the protocol taken out of what it types. */
class TelnetClient implements GatewayClient {
  readonly negotiator = new IacNegotiator();
  readonly #socket: Socket;
  readonly #chunks: AsyncIterator<Buffer>;
  #next: Promise<IteratorResult<Buffer>> | undefined;
  #early: Uint8Array = NOTHING;

  constructor(socket: Socket) {
    this.#socket = socket;
    this.#chunks = socket.iterator({ destroyOnReturn: false });
  }

  /** What has come next, cleaned; nothing at the end. A read that is given up is carried on by the next. */
  async #feed(): Promise<Uint8Array | undefined> {
    this.#next ??= this.#chunks.next();
    const { done, value } = await this.#next;
    this.#next = undefined;
    if (done === true) {
      return undefined;
    }
    const { reply, cleaned } = this.negotiator.feed(value);
    if (reply.length > 0) {
      await this.#send(reply);
    }
    return cleaned;
  }

  /**
   * Ask it what it is, for `timeoutS` at most.
   *
   * What it types meanwhile is kept: a client that types before it is asked has
   * still typed.
   *
   * @returns Whether it is still there.
   */
  async negotiate(timeoutS: number): Promise<boolean> {
    await this.#send(this.negotiator.startBytes());
    let timer: NodeJS.Timeout | undefined;
    const late = new Promise<"late">((resolve) => {
      timer = setTimeout(() => resolve("late"), timeoutS * 1000);
    });
    try {
      while (!this.negotiator.done() && this.#early.length < MAX_EARLY_BYTES) {
        this.#next ??= this.#chunks.next();
        // Only the waiting is given up: what comes later is not read twice.
        if ((await Promise.race([this.#next, late])) === "late") {
          return true;
        }
        const typed = await this.#feed();
        if (typed === undefined) {
          return false;
        }
        this.#early = Buffer.concat([this.#early, typed]);
      }
      return true;
    } finally {
      clearTimeout(timer);
    }
  }

  async read(): Promise<Uint8Array | undefined> {
    let typed: Uint8Array | undefined = this.#early;
    this.#early = NOTHING;
    while (typed?.length === 0) {
      typed = await this.#feed();
    }
    return typed;
  }

  write(data: Uint8Array): Promise<void> {
    return this.#send(telnetLineEnds(data));
  }

  #send(data: Uint8Array): Promise<void> {
    return new Promise((resolve, reject) => {
      this.#socket.write(data, (error) => (error ? reject(error) : resolve()));
    });
  }
}

/** A telnet listener in front of a session server. */
export class TelnetGateway {
  readonly #options: TelnetGatewayOptions;

  constructor(options: TelnetGatewayOptions) {
    this.#options = options;
  }

  /**
   * Start listening.
   *
   * @throws {Error} Before binding, when the address is not one an
   *   unauthenticated listener may use.
   */
  async start(host: string = DEFAULT_TELNET_HOST, port: number = DEFAULT_TELNET_PORT): Promise<RunningTelnetGateway> {
    // Checked before the socket is opened, so a refused configuration never
    // holds a port even briefly.
    assertBindAllowed(host, this.#options.allowUnauthenticated === true);

    const limiter = new ConnectionLimiter(
      this.#options.maxConnectionsPerIp ?? DEFAULT_GATEWAY_CONNECTIONS_PER_IP,
      this.#options.maxConnections,
    );
    const sessions = new Map<Socket, Promise<void>>();
    const server: Server = createServer((socket) => {
      // A connection that fails is one client's problem, not the listener's.
      socket.on("error", () => socket.destroy());
      const { remoteAddress, remotePort } = socket;
      const slot = limiter.admit(peerFrom({ ip: remoteAddress, port: remotePort }));
      if (slot === undefined) {
        getLogger("provide.uterm.gateway").warn({ peer: remoteAddress }, "gateway_connection_refused");
        socket.destroy();
        return;
      }
      // Keystrokes must not wait for more.
      socket.setNoDelay(true);
      const over = this.#serve(socket).finally(() => {
        socket.destroySoon();
        slot.release();
        sessions.delete(socket);
      });
      sessions.set(socket, over);
    });

    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(port, host, () => {
        server.removeListener("error", reject);
        resolve();
      });
    });

    return {
      // Asked of the server rather than assumed: a caller that asked for port
      // zero needs the one it actually got.
      port: portOf(server.address()),
      get connections(): number {
        return sessions.size;
      },
      close: async () => {
        const closed = new Promise<void>((resolve) => server.close(() => resolve()));
        const open = [...sessions];
        for (const [socket] of open) {
          socket.destroy();
        }
        await Promise.all(open.map(([, over]) => over));
        await closed;
      },
    };
  }

  /** Learn what one client is, then have its session. */
  async #serve(socket: Socket): Promise<void> {
    const { iacNegotiate = true, iacNegotiateTimeoutS = DEFAULT_NEGOTIATE_TIMEOUT_S, serve } = this.#options;
    const client = new TelnetClient(socket);
    const { negotiator } = client;
    try {
      if (iacNegotiate && !(await client.negotiate(iacNegotiateTimeoutS))) {
        return;
      }
      const colormode = negotiator.derivedColormode();
      await serve(client, { colormode, term: negotiator.term, env: { ...negotiator.env } });
    } catch (error) {
      getLogger("provide.uterm.gateway").warn({ error }, "gateway_session_failed");
    }
  }
}
