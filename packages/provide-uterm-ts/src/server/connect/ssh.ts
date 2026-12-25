//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** An SSH shell on a session's host. */

import { once } from "node:events";
import { readFile, stat } from "node:fs/promises";
import type { AnyAuthMethod, Client, ClientChannel, ServerHostKeyAlgorithm } from "ssh2";
// From the default export: Node sees no named ones in the package.
import ssh2 from "ssh2";
import {
  ConnectorRefusedError,
  type SshConnectOptions,
  type SshConnectorSession,
  SshReadTimeout,
} from "../../connectors/index.ts";
import { ByteReader, within, writeAll } from "./byte-reader.ts";
import { dialTarget, type TargetPolicy } from "./dial-target.ts";
import { KnownHosts } from "./known-hosts.ts";

/** How long a host has to answer, and then to let us in. */
const CONNECT_TIMEOUT_S = 30;

/** How long a read waits. */
const READ_TIMEOUT_MS = 100;

/** How long the host has to say goodbye. */
const CLOSE_TIMEOUT_MS = 1000;

/** The largest file of host keys that is read. */
const MAX_KNOWN_HOSTS_BYTES = 4 * 1024 * 1024;

/** What a host may prove itself with. Not `ssh-rsa` itself, whose signatures are SHA-1. */
const HOST_KEY_ALGORITHMS: readonly ServerHostKeyAlgorithm[] = [
  "ssh-ed25519",
  "ecdsa-sha2-nistp256",
  "ecdsa-sha2-nistp384",
  "ecdsa-sha2-nistp521",
  "rsa-sha2-512",
  "rsa-sha2-256",
];

/** A question for a password, as hosts that ask rather than take one put it. */
const ASKS_FOR_PASSWORD = /password/i;

async function knownHostsIn(path: string): Promise<KnownHosts> {
  if ((await stat(path)).size > MAX_KNOWN_HOSTS_BYTES) {
    throw new ConnectorRefusedError(`${path}: larger than ${MAX_KNOWN_HOSTS_BYTES} bytes`);
  }
  const text = await readFile(path, "utf8");
  try {
    return new KnownHosts(text);
  } catch (error) {
    throw new ConnectorRefusedError(`${path}: ${(error as Error).message}`);
  }
}

/** The kinds of key to ask a host for, those that can be checked first. */
function hostKeyAlgorithms(known: readonly string[]): ServerHostKeyAlgorithm[] {
  const checkable = (name: string) => known.includes(name.startsWith("rsa-sha2-") ? "ssh-rsa" : name);
  return [...HOST_KEY_ALGORITHMS].sort((a, b) => Number(checkable(b)) - Number(checkable(a)));
}

/**
 * Everything the host is offered, in this order: the session's keys, then its
 * password. Nothing of the server's own.
 */
function offers({ username, password, clientKeys }: SshConnectOptions): AnyAuthMethod[] {
  return [
    { type: "none", username },
    ...clientKeys.map((key) => ({ type: "publickey" as const, username, key })),
    ...(password === undefined
      ? []
      : [
          { type: "password" as const, username, password },
          {
            type: "keyboard-interactive" as const,
            username,
            prompt: (
              _name: string,
              _instructions: string,
              _language: string,
              questions: { prompt: string }[],
              answer: (answers: string[]) => void,
            ) => {
              // The one question it is the answer to, and no other.
              const [only, ...more] = questions;
              answer(only !== undefined && more.length === 0 && ASKS_FOR_PASSWORD.test(only.prompt) ? [password] : []);
            },
          },
        ]),
  ];
}

/** Settles when the host has let us in. */
function admitted(client: Client): Promise<void> {
  return new Promise((resolve, reject) => {
    client.once("ready", resolve);
    client.once("close", () => reject(new Error("the host closed the connection")));
    // Stays for as long as the connection: one that breaks says so, and then closes.
    client.on("error", reject);
  });
}

function shell(client: Client, { cols, rows }: SshConnectOptions): Promise<ClientChannel> {
  return new Promise((resolve, reject) => {
    client.shell({ term: "ansi", cols, rows }, (error, channel) => (error ? reject(error) : resolve(channel)));
  });
}

/**
 * Open a shell on a host, if `policy` lets the session go there and the host
 * is who it should be.
 *
 * @throws {EgressBlockedError} When it may not.
 * @throws {ConnectorRefusedError} When the file of host keys cannot be read as one.
 */
export async function connectSsh(options: SshConnectOptions, policy: TargetPolicy): Promise<SshConnectorSession> {
  const { host, port, knownHosts } = options;
  const known = knownHosts === undefined ? undefined : await knownHostsIn(knownHosts);
  const sock = await dialTarget(host, port, CONNECT_TIMEOUT_S, policy);
  const address = sock.remoteAddress;
  const client = new ssh2.Client();
  let distrust: string | undefined;
  try {
    const ready = admitted(client);
    client.connect({
      sock,
      username: options.username,
      readyTimeout: CONNECT_TIMEOUT_S * 1000,
      authHandler: offers(options),
      algorithms: { serverHostKey: hostKeyAlgorithms(known?.typesFor(host, port) ?? []) },
      hostVerifier: (blob: Buffer) => {
        distrust = known?.complaint(host, port, blob);
        return distrust === undefined;
      },
    });
    await ready;
    const channel = await shell(client, options);
    channel.stderr.resume();
    return over(client, channel, address);
  } catch (error) {
    client.destroy();
    sock.destroy();
    throw distrust === undefined ? error : new Error(`host key verification failed: ${distrust}`);
  }
}

/** A shell that is open, as the connector drives one. */
function over(client: Client, channel: ClientChannel, address: string | undefined): SshConnectorSession {
  const reader = new ByteReader(channel);
  let reading: Promise<Uint8Array> | undefined;
  let gone = false;
  client.once("close", () => {
    gone = true;
  });
  return {
    read: async (size) => {
      // One that was given up on goes on: what it brings is for the next.
      reading ??= reader.take(size);
      const data = await within(reading, READ_TIMEOUT_MS);
      if (data === undefined) {
        throw new SshReadTimeout();
      }
      reading = undefined;
      return { binary: true, data };
    },
    write: async (data) => {
      if (gone) {
        // The channel takes it all the same, and tells nobody.
        throw new Error("the host has gone");
      }
      await writeAll(channel, data);
    },
    writeEof: async () => {
      channel.end();
    },
    closeProcess: async () => {
      channel.close();
    },
    closeConnection: async () => {
      if (!gone) {
        const closed = once(client, "close");
        client.end();
        await within(closed, CLOSE_TIMEOUT_MS);
        client.destroy();
      }
    },
    peerIp: () => address,
  };
}
