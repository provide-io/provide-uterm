//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The SSH server.
 *
 * Port of `start_ssh_server` from `provide.uterm.transports.ssh`, over `ssh2`
 * where the reference uses asyncssh.
 *
 * Everything it decides was ported before it and is composed here: the
 * permissive-auth refusal and per-IP limit from `ssh-policy`, the key store
 * from `host-key`, and the byte adapters from `transports/ssh`. What is left
 * is the wiring — which the reference marks no-cover as a live-connection
 * callback, and which this port stands up on an ephemeral port and connects
 * to for real.
 */

import { type AddressInfo, createServer, type Socket } from "node:net";
import type { AuthContext, Connection, ServerChannel } from "ssh2";
import ssh2 from "ssh2";
import { BIND_ALL, SSH_PORT } from "../defaults/index.ts";
import { type SshProcess, SshStreamReader, SshStreamWriter } from "../transports/index.ts";
import { generateHostKey, getOrCreateHostKey } from "./host-key.ts";
import {
  assertAuthenticationConfigured,
  ConnectionLimiter,
  type ConnectionSlot,
  DEFAULT_MAX_CONNECTIONS_PER_IP,
  peerFrom,
  validatePassword,
  validatePublicKey,
} from "./ssh-policy.ts";
import { accept, isSignedByItsKey } from "./ssh-signature.ts";

// `ssh2` is CommonJS. Node's native ESM loader exposes its complete API on
// the default export; named imports only appear to work to TypeScript because
// the declaration package models the CommonJS properties as named exports.
const { Server } = ssh2;

/** What a session does with its two halves, on which terminal. */
export type SshConnectionHandler = (
  reader: SshStreamReader,
  writer: SshStreamWriter,
  terminal: SshTerminal,
) => Promise<void>;

/** What a client says its terminal is. */
export interface SshTerminal {
  term: string;
  /** Of its environment, what the colours depend on. */
  env: Record<string, string>;
}

/** How to start the server. */
export interface SshServerOptions {
  /** Who gets in with a password, and who with a key. */
  credentialsValidator?: ((user: string, password: string) => boolean) | undefined;
  publicKeyValidator?: ((user: string, key: unknown) => boolean) | undefined;
  /** The bind address. Anything but loopback needs a validator or an opt-in. */
  host?: string;
  /** The port, or zero to take whatever the system gives. */
  port?: number;
  /** Where the host key lives. One is made there when there is none. */
  hostKeyDir?: string;
  /** The host key itself, as a private key file has it. With neither, every run has a new one. */
  hostKey?: string;
  /** How many connections there may be, from one address and in all. */
  maxConnectionsPerIp?: number;
  maxConnections?: number;
  /** How long a connection may go without a session: before one, between two, and after the last. */
  sessionTimeoutMs?: number;
  /** Explicitly permit accepting any credential on a public bind. */
  allowUnauthenticated?: boolean;
  /** Told when a connection is refused or a session fails. */
  onEvent?: (event: string, detail: Record<string, unknown>) => void;
}

/** A server that is listening. */
export interface RunningSshServer {
  readonly host: string;
  /** The port actually bound, which is what a caller needs when it asked for zero. */
  readonly port: number;
  close(): Promise<void>;
}

/** What a server runs with, once the defaults are filled in. */
export interface ResolvedSshServerOptions {
  host: string;
  port: number;
  maxConnectionsPerIp: number;
}

/**
 * Fill in the defaults.
 *
 * Separate from starting, so what a server would bind can be asserted without
 * binding it — a test that took the default port would have to hold 2222,
 * which is neither reliable nor its business.
 */
export function resolveSshServerOptions(options: SshServerOptions): ResolvedSshServerOptions {
  return {
    host: options.host ?? BIND_ALL,
    port: options.port ?? SSH_PORT,
    maxConnectionsPerIp: options.maxConnectionsPerIp ?? DEFAULT_MAX_CONNECTIONS_PER_IP,
  };
}

/** What the server calls itself. */
const SERVER_IDENT = "provide-uterm";

/** How long a connection may go without a session. */
const DEFAULT_SESSION_TIMEOUT_MS = 30_000;

/** How often a client is asked whether it is still there. */
const KEEPALIVE_INTERVAL_MS = 60_000;

/** Ends a connection that goes without a session for too long. */
interface Idle {
  start(): void;
  stop(): void;
}

/** Requests to be let in that one connection may lose. */
const MAX_REFUSALS = 6;

/** Sessions one connection may have at once. */
const MAX_SESSIONS = 8;

/** The longest description of a terminal that is looked at. */
const MAX_DESCRIPTION_LENGTH = 256;

/** The variables that say which colours a terminal shows. */
const COLOR_VARIABLES: ReadonlySet<string> = new Set(["TERM", "COLORTERM"]);

/**
 * Whether to accept one request to log in.
 *
 * Accepting a key that nothing was signed with only invites the client to sign
 * with it; `ssh2` answers such a request without letting anybody in.
 */
function accepts(context: AuthContext, options: SshServerOptions): boolean {
  const { credentialsValidator, publicKeyValidator } = options;
  switch (context.method) {
    case "none":
      // How a client asks what there is. Let in here, it would never show its key.
      return false;
    case "password":
      return validatePassword(context.username, context.password, credentialsValidator);
    case "publickey":
      return (
        validatePublicKey(context.username, context.key, publicKeyValidator) &&
        (context.signature === undefined || isSignedByItsKey(context))
      );
    default:
      // Any other method, as keyboard-interactive is, is accepted only where
      // nothing is being checked at all, which `assertAuthenticationConfigured`
      // has already confined to a loopback bind or an explicit opt-in.
      return credentialsValidator === undefined && publicKeyValidator === undefined;
  }
}

/** Adapt a channel to the process shape the byte adapters expect. */
function processFor(channel: ServerChannel, peer: readonly [string, number] | undefined): SshProcess {
  // Asked for one at a time: a client whose session is slow to read has to wait.
  // One that has said all it will may still be answered.
  const chunks = channel.iterator({ destroyOnReturn: false }) as AsyncIterator<Uint8Array>;
  return {
    stdin: {
      async read(): Promise<unknown> {
        // Nothing left and the far end has gone: the adapter reads that as
        // the end of the stream.
        const { done, value } = await chunks.next();
        return done === true ? undefined : value;
      },
    },
    stdout: {
      write(data: Uint8Array): void {
        channel.write(data);
      },
      async drain(): Promise<void> {
        if (channel.writableNeedDrain) {
          await new Promise<void>((resolve) => {
            channel.once("drain", resolve);
            channel.once("close", resolve);
          });
        }
      },
    },
    exit(code: number): void {
      channel.exit(code);
      channel.end();
    },
    close(): void {
      channel.close();
    },
    getExtraInfo(): unknown {
      // The name is not consulted: the writer is the only caller and asks
      // for the peer alone, having already decided that anything else takes
      // the caller's default.
      return peer;
    },
  };
}

/**
 * Start an SSH server.
 *
 * @throws {PermissiveAuthError} When it would accept any credential on a
 *   non-loopback bind without an explicit opt-in.
 * @throws {InsecureHostKeyError} When an existing host key's permissions are
 *   wrong.
 */
export async function startSshServer(
  handler: SshConnectionHandler,
  options: SshServerOptions,
): Promise<RunningSshServer> {
  const { host, port: wantedPort, maxConnectionsPerIp } = resolveSshServerOptions(options);
  // Checked first, before a key is generated or a socket opened: a server
  // that must not start should not leave anything behind.
  assertAuthenticationConfigured({
    host,
    hasPasswordValidator: options.credentialsValidator !== undefined,
    hasPublicKeyValidator: options.publicKeyValidator !== undefined,
    allowUnauthenticated: options.allowUnauthenticated === true,
  });

  const hostKey =
    options.hostKey ?? (options.hostKeyDir === undefined ? generateHostKey() : getOrCreateHostKey(options.hostKeyDir));
  const limiter = new ConnectionLimiter(maxConnectionsPerIp, options.maxConnections);
  const report = options.onEvent ?? ((): void => undefined);
  const sessionTimeoutMs = options.sessionTimeoutMs ?? DEFAULT_SESSION_TIMEOUT_MS;
  /** What `ssh2` is given to speak over, and the sessions on it. */
  const sockets = new Set<Socket>();
  const sessions = new Set<Promise<void>>();

  /** Speak with one client, who has been let through to here. */
  const serve = (client: Connection, idle: Idle, peer: readonly [string, number] | undefined): void => {
    let refusals = 0;
    let open = 0;
    let active = 0;

    client.on("authentication", (context) => {
      const { username: user, method } = context;
      let accepted = false;
      try {
        accepted = accepts(context, options);
      } catch (error) {
        // A validator that fails has vouched for nobody.
        report("authentication_failed", { user, method, error: (error as Error).message });
      }
      if (accepted) {
        accept(context);
        return;
      }
      report("authentication_rejected", { user, method });
      refusals += 1;
      if (refusals > MAX_REFUSALS) {
        client.end();
        return;
      }
      context.reject();
    });

    client.on("session", (accept, reject) => {
      if (open >= MAX_SESSIONS) {
        reject();
        return;
      }
      open += 1;
      const session = accept();
      const terminal: SshTerminal = { term: "", env: {} };
      const start = (accepter: () => ServerChannel | undefined): void => {
        const channel = accepter();
        if (channel === undefined) {
          // Asked for again on a channel that has its shell.
          return;
        }
        active += 1;
        idle.stop();
        const process = processFor(channel, peer);
        const writer = new SshStreamWriter(process);
        const held = handler(new SshStreamReader(process), writer, terminal)
          .catch((error: unknown) => {
            // A handler that throws ends its own session and nothing else: one
            // session's failure must not take the server down.
            report("session_failed", { error: (error as Error).message, peer: peer?.[0] });
            writer.close();
          })
          .finally(() => {
            sessions.delete(held);
            active -= 1;
            if (active === 0) {
              idle.start();
            }
          });
        sessions.add(held);
      };
      session.on("pty", (acknowledge, _refuse, { term }) => {
        if (term.length <= MAX_DESCRIPTION_LENGTH) {
          terminal.term = term;
        }
        // Absent when the client wants no answer.
        acknowledge?.();
      });
      session.on("env", (acknowledge, _refuse, { key, val }) => {
        if (COLOR_VARIABLES.has(key) && val.length <= MAX_DESCRIPTION_LENGTH) {
          terminal.env[key] = val;
        }
        acknowledge?.();
      });
      session.on("shell", start);
      session.on("exec", start);
      session.once("close", () => {
        open -= 1;
      });
    });

    client.on("error", (error: Error) => report("client_error", { error: error.message, peer: peer?.[0] }));
  };

  /** `ssh2` for one connection, so that whom it reports is whoever is on that one. */
  const speaker = () =>
    new Server({ hostKeys: [hostKey], ident: SERVER_IDENT, keepaliveInterval: KEEPALIVE_INTERVAL_MS });
  // A key that cannot be used is refused now, and not when somebody calls.
  speaker();
  const listener = createServer((socket) => {
    const peer = peerFrom({ ip: socket.remoteAddress, port: socket.remotePort });
    const slot: ConnectionSlot | undefined = limiter.admit(peer);
    if (slot === undefined) {
      report("connection_rejected", { reason: "per-ip limit", peer: peer?.[0] });
      socket.destroy();
      return;
    }
    sockets.add(socket);
    let timer: NodeJS.Timeout | undefined;
    const idle: Idle = {
      stop: () => clearTimeout(timer),
      start: () => {
        if (socket.destroyed) {
          return;
        }
        timer = setTimeout(() => {
          report("connection_without_session", { peer: peer?.[0] });
          socket.destroy();
        }, sessionTimeoutMs);
      },
    };
    idle.start();
    // Given back however the connection ends, including a failed handshake —
    // otherwise one aborted attempt would hold a slot for the process's life.
    socket.once("close", () => {
      idle.stop();
      slot.release();
      sockets.delete(socket);
    });
    socket.setNoDelay(true);
    speaker()
      .on("connection", (client) => serve(client, idle, peer))
      .injectSocket(socket);
  });

  const port = await new Promise<number>((resolve, reject) => {
    listener.once("error", reject);
    listener.listen(wantedPort, host, () => {
      listener.off("error", reject);
      resolve((listener.address() as AddressInfo).port);
    });
  });
  report("server_started", { host, port });

  return {
    host,
    port,
    async close(): Promise<void> {
      const closed = new Promise<void>((resolve) => listener.close(() => resolve()));
      for (const socket of sockets) {
        socket.destroy();
      }
      await Promise.all(sessions);
      await closed;
    },
  };
}
