//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The SSH side of the gateway: who may come in, and the terminal they bring.
 *
 * A public key is the only way in, and the server says whether it is one. What
 * a visitor then sees is in `ssh-visit.ts`.
 *
 * Port of `provide.uterm.gateway.ssh_server`.
 */

import { createHash } from "node:crypto";
import { once } from "node:events";
import { createServer, type Socket } from "node:net";
import type { AuthContext, Connection, PublicKeyAuthContext, ServerChannel, Session } from "ssh2";
import ssh2 from "ssh2";
import type { ColorMode } from "../colors/index.ts";
import { legibleFingerprints, parsePublicKey, type SshKeyTextError } from "../sshlogin/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger } from "../telemetry/index.ts";
import { listenOn } from "../transports/listen.ts";
import { deriveColormode } from "./iac.ts";
import type { GatewayKeys } from "./key-files.ts";
import { NoAnswerError, type ServerClient } from "./server-client.ts";
import { Doorway, type DoorwayLimits, peerAddress, type Room } from "./ssh-doorway.ts";
import { refuseMoreKeys, sendBanner } from "./ssh-packets.ts";
import { accept, isSignedByItsKey, usesSha1 } from "./ssh-signature.ts";
import {
  VISIT_TIMES,
  type VisitedServer,
  VisitorLeftError,
  type VisitorTerminal,
  visit,
  whyNotAsked,
} from "./ssh-visit.ts";

/** What one gateway allows. */
export interface GatewayLimits extends DoorwayLimits {
  /** Keys that one connection may offer. */
  keysTried: number;
  /** How long a connection has until it has logged in. */
  loginTimeoutMs: number;
  /** Shells of one connection at once. */
  shells: number;
  /** What one connection may say of its environment, for all its shells together. */
  env: { readonly requests: number; readonly bytes: number };
  keepaliveMs: number;
}

export const GATEWAY_LIMITS: Readonly<GatewayLimits> = {
  waitingPerPlace: 10,
  connections: 1000,
  keysTried: 6,
  loginTimeoutMs: 30_000,
  shells: 10,
  env: { requests: 32, bytes: 1024 },
  keepaliveMs: 30_000,
};

/** How often a client that says nothing is asked before it is given up. */
const KEEPALIVE_COUNT = 3;
/** What the gateway calls itself. */
const SERVER_IDENT = "provide-uterm";
/** The rows of the largest terminal there is, whatever a client says. An empty line is written for each. */
const MAX_ROWS = 1000;
/** The longest description of a terminal that is looked at. */
const MAX_DESCRIPTION_LENGTH = 256;
/** The only way to log in. */
const METHODS: "publickey"[] = ["publickey"];

/** What a gateway asks of the server. */
export type AskedServer = VisitedServer & Pick<ServerClient, "isKnown" | "keysPage">;

/** How a gateway is run. */
export interface SshGatewayOptions {
  server: AskedServer;
  keys: Pick<GatewayKeys, "hostKey">;
  bind: string;
  /** Zero for one that is free. */
  port: number;
  limits?: Partial<GatewayLimits>;
  times?: typeof VISIT_TIMES;
}

/** A gateway that is listening. */
export interface RunningSshGateway {
  /** The port it has. */
  readonly port: number;
  close(): Promise<void>;
}

const logger = () => getLogger("provide.uterm.gateway");

const fingerprintOf = (key: Uint8Array) =>
  `SHA256:${createHash("sha256").update(key).digest("base64").replace(/=+$/, "")}`;

/** What one connection has in common with the others. */
interface Surroundings {
  server: AskedServer;
  limits: GatewayLimits;
  times: typeof VISIT_TIMES;
  /** The visits that have not ended yet. */
  visits: Set<Promise<void>>;
}

/** One SSH connection. */
class GatewayConnection {
  readonly #around: Surroundings;
  readonly #socket: Socket;
  readonly #client: Connection;
  readonly #address: string;
  /** Whether the server knows each key that was offered. */
  readonly #known = new Map<string, Promise<boolean>>();
  /**
   * The key whose signature was good, and the name it came with.
   *
   * A key that is only offered says nothing about who is there: anybody can
   * offer any public key.
   */
  #login: { fingerprint: string; username: string } | undefined;
  #shells = 0;
  readonly #said = { requests: 0, bytes: 0 };
  readonly #ended = new AbortController();

  constructor(around: Surroundings, socket: Socket, client: Connection, address: string, room: Room) {
    this.#around = around;
    this.#socket = socket;
    this.#client = client;
    this.#address = address;
    socket.once("close", () => this.#ended.abort());
    client.on("authentication", (context) => void this.#logIn(context));
    client.on("ready", () => {
      room.loggedIn();
      const { fingerprint } = this.#login as { fingerprint: string };
      logger().info({ fingerprint: legibleFingerprints(fingerprint), address }, "gateway_logged_in");
    });
    client.on("session", (accept, reject) => {
      if (this.#shells >= around.limits.shells) {
        reject();
        return;
      }
      this.#open(accept());
    });
    // It is followed by the end of the connection, which is what is waited for.
    client.on("error", (error: Error) => logger().debug({ error: diagnosticCode(error) }, "gateway_client_error"));
  }

  /** Answer one request to log in. Never rejects. */
  async #logIn(context: AuthContext): Promise<void> {
    if (context.method !== "publickey") {
      context.reject(METHODS);
      return;
    }
    const fingerprint = fingerprintOf(context.key.data);
    let known = this.#known.get(fingerprint);
    if (known === undefined) {
      if (this.#known.size >= this.#around.limits.keysTried) {
        refuseMoreKeys(this.#client);
        this.#socket.end();
        return;
      }
      known = this.#isKnown(fingerprint, context);
      this.#known.set(fingerprint, known);
    }
    const isSigned = context.signature !== undefined;
    if (!(await known) || usesSha1(context) || (isSigned && !isSignedByItsKey(context))) {
      context.reject(METHODS);
      return;
    }
    if (isSigned) {
      this.#login = { fingerprint, username: context.username };
    }
    accept(context);
  }

  /** Whether the server knows a key; whoever offers it is told why not. */
  async #isKnown(fingerprint: string, { key }: PublicKeyAuthContext): Promise<boolean> {
    try {
      parsePublicKey(`${key.algo} ${key.data.toString("base64")}`);
    } catch (error) {
      sendBanner(this.#client, `The key ${fingerprint} cannot be used here: ${(error as SshKeyTextError).message}\r\n`);
      return false;
    }
    const { server } = this.#around;
    let known: boolean;
    try {
      known = await server.isKnown({ fingerprint, address: this.#address });
    } catch (error) {
      if (!(error instanceof NoAnswerError)) {
        logger().error({ error: diagnosticCode(error) }, "gateway_key_check_failed");
      }
      sendBanner(this.#client, `${whyNotAsked(error)}\r\n`);
      return false;
    }
    if (!known) {
      sendBanner(
        this.#client,
        `The key ${fingerprint} is not known here, or its holder has not signed in for a while.\r\n` +
          `Sign in and look at ${server.keysPage}\r\n`,
      );
    }
    return known;
  }

  /** A session of the connection: a shell, and nothing but a shell. */
  #open(session: Session): void {
    this.#shells += 1;
    session.once("close", () => {
      this.#shells -= 1;
    });
    const size = { rows: 0 };
    let term: string | undefined;
    const env: Record<string, string> = {};
    let started = false;
    session.on("pty", (accept, _reject, info) => {
      size.rows = info.rows;
      term = info.term.slice(0, MAX_DESCRIPTION_LENGTH);
      accept?.();
    });
    session.on("window-change", (accept, _reject, { rows }) => {
      size.rows = rows;
      accept?.();
    });
    session.on("env", (accept, reject, { key, val }) => {
      if (started) {
        reject?.();
        return;
      }
      if (this.#saysTooMuch(key, val)) {
        logger().warn({ address: this.#address }, "gateway_too_much_environment");
        this.#socket.end();
        return;
      }
      if (key !== "COLORTERM") {
        reject?.();
        return;
      }
      env.COLORTERM = val.slice(0, MAX_DESCRIPTION_LENGTH);
      accept?.();
    });
    session.on("shell", (accept) => {
      const channel = accept() as ServerChannel | undefined;
      if (channel === undefined) {
        // Asked for again on a channel that has its shell.
        return;
      }
      started = true;
      const colorMode = (deriveColormode(term, env) ?? "passthrough") as ColorMode;
      const visited = this.#visit(channel, new ChannelTerminal(channel, this.#ended.signal, size, colorMode)).finally(
        () => this.#around.visits.delete(visited),
      );
      this.#around.visits.add(visited);
    });
  }

  /** Count one more variable, and say whether that is more than there may be. */
  #saysTooMuch(key: string, value: string): boolean {
    const { requests, bytes } = this.#around.limits.env;
    this.#said.requests += 1;
    this.#said.bytes += Buffer.byteLength(key) + Buffer.byteLength(value);
    return this.#said.requests > requests || this.#said.bytes > bytes;
  }

  /** Show somebody around until they leave. Never rejects. */
  async #visit(channel: ServerChannel, terminal: ChannelTerminal): Promise<void> {
    const { server, times } = this.#around;
    const { fingerprint, username } = this.#login as { fingerprint: string; username: string };
    let status = 1;
    try {
      status = await visit(terminal, server, { fingerprint, address: this.#address }, username, times);
    } catch (error) {
      logger().error({ error: diagnosticCode(error) }, "gateway_visit_failed");
    }
    channel.exit(status);
    channel.end();
  }
}

/** The channel of a shell as the terminal of a visitor. */
class ChannelTerminal implements VisitorTerminal {
  readonly colorMode: ColorMode;
  readonly gone: AbortSignal;
  readonly #channel: ServerChannel;
  readonly #size: { readonly rows: number };
  readonly #typed: AsyncIterator<Uint8Array>;

  constructor(channel: ServerChannel, connection: AbortSignal, size: { readonly rows: number }, colorMode: ColorMode) {
    this.colorMode = colorMode;
    this.#channel = channel;
    this.#size = size;
    // Asked for a piece at a time: a client that types faster than the server takes it has to wait.
    this.#typed = channel.iterator({ destroyOnReturn: false }) as AsyncIterator<Uint8Array>;
    const closed = new AbortController();
    channel.once("close", () => closed.abort());
    // A connection that is cut off closes none of its channels.
    this.gone = AbortSignal.any([closed.signal, connection]);
  }

  get rows(): number {
    return Math.min(this.#size.rows, MAX_ROWS);
  }

  async read(): Promise<Uint8Array | undefined> {
    const typed = await this.#unlessGone(this.#typed.next());
    return typed?.done === true ? undefined : typed?.value;
  }

  async write(data: Uint8Array): Promise<void> {
    if (this.gone.aborted || this.#channel.writableEnded) {
      throw new VisitorLeftError();
    }
    if (data.length > 0 && !this.#channel.write(data)) {
      await this.#unlessGone(once(this.#channel, "drain"));
    }
  }

  /** What `work` gives; nothing if it fails, or they go first. */
  #unlessGone<T>(work: Promise<T>): Promise<T | undefined> {
    const done = new AbortController();
    return new Promise<T | undefined>((resolve) => {
      const leave = () => resolve(undefined);
      this.gone.addEventListener("abort", leave, { signal: done.signal });
      if (this.gone.aborted) {
        leave();
      }
      work.then(resolve, leave);
    }).finally(() => done.abort());
  }
}

/** Open the gateway's door. */
export async function startSshGateway(options: SshGatewayOptions): Promise<RunningSshGateway> {
  const { server, keys, bind, port, times = VISIT_TIMES } = options;
  const limits = { ...GATEWAY_LIMITS, ...options.limits };
  const around: Surroundings = { server, limits, times, visits: new Set() };
  const doorway = new Doorway(limits);
  const sockets = new Set<Socket>();
  /** `ssh2` for one connection, so that whom it reports is whoever is on that one. */
  const speaker = () =>
    new ssh2.Server({
      hostKeys: [keys.hostKey],
      ident: SERVER_IDENT,
      // A little that is sent could be a lot to unpack.
      algorithms: { compress: ["none"] },
      keepaliveInterval: limits.keepaliveMs,
      keepaliveCountMax: KEEPALIVE_COUNT,
    });
  // A key that cannot be used is refused now, and not when somebody calls.
  speaker();

  const listener = createServer((socket) => {
    const address = peerAddress(socket.remoteAddress);
    const room = doorway.come(address);
    if (room === undefined) {
      logger().warn({ address }, "gateway_too_many_connections");
      socket.destroy();
      return;
    }
    sockets.add(socket);
    const late = setTimeout(() => socket.destroy(), limits.loginTimeoutMs);
    socket.once("close", () => {
      clearTimeout(late);
      room.leave();
      sockets.delete(socket);
    });
    socket.setNoDelay(true);
    speaker()
      .on("connection", (client) => {
        client.once("ready", () => clearTimeout(late));
        new GatewayConnection(around, socket, client, address as string, room);
      })
      .injectSocket(socket);
  });
  const address = await listenOn(listener, port, bind);
  return {
    port: address.port,
    async close() {
      const closed = new Promise<void>((resolve) => listener.close(() => resolve()));
      for (const socket of sockets) {
        socket.destroy();
      }
      await Promise.all(around.visits);
      await closed;
    },
  };
}
