//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The two keys of an SSH gateway: how they are made and how they are read.
 *
 * One signs the gateway's passes, the other is the SSH host key. They are made
 * once, by `uterm-ts gateway init`: a host key that changes with every start
 * teaches people to ignore the warning about it.
 *
 * Port of `provide.uterm.gateway.key_files`.
 */

import { createPrivateKey, createPublicKey, generateKeyPairSync, type KeyObject } from "node:crypto";
import { closeSync, fstatSync, mkdirSync, openSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import ssh2 from "ssh2";
import { parsePublicKey } from "../sshlogin/index.ts";
import { generateHostKey } from "./host-key.ts";

export const PASS_KEY_FILE = "gateway_key.pem";
export const HOST_KEY_FILE = "ssh_host_ed25519_key";

const CURVE = "prime256v1";
const MAX_FILE_BYTES = 64 * 1024;

/** What signs passes, and what tells an SSH client that it is at the right gateway. */
export interface GatewayKeys {
  passKey: KeyObject;
  /** What the server's configuration holds of it. */
  publicPem: string;
  /** The host key as its file has it. */
  hostKey: string;
  /** What a `known_hosts` holds of it, after the name of the host. */
  hostKeyLine: string;
  hostKeyFingerprint: string;
}

/** The public line of the host key in `pem`, or nothing if it holds none that can be read. */
function publicLineOf(pem: string): string | undefined {
  const key = ssh2.utils.parseKey(pem);
  return key instanceof Error || !key.isPrivateKey()
    ? undefined
    : `${key.type} ${key.getPublicSSH().toString("base64")}`;
}

function keysOf(passKey: KeyObject, hostKey: string, hostKeyLine: string): GatewayKeys {
  return {
    passKey,
    publicPem: createPublicKey(passKey).export({ type: "spki", format: "pem" }).toString(),
    hostKey,
    hostKeyLine,
    hostKeyFingerprint: parsePublicKey(hostKeyLine).fingerprint,
  };
}

/** Write a file that is not there yet. Neither a file nor a link that is there is written to. */
function writeNew(path: string, content: string): void {
  writeFileSync(path, content, { flag: "wx", mode: 0o600 });
}

/**
 * Make both keys in `directory`.
 *
 * @throws {Error} With the code `EEXIST` if either is there.
 */
export function createKeys(directory: string): GatewayKeys {
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  const { privateKey } = generateKeyPairSync("ec", { namedCurve: CURVE });
  const hostKey = generateHostKey("");
  const first = join(directory, PASS_KEY_FILE);
  writeNew(first, privateKey.export({ type: "pkcs8", format: "pem" }).toString());
  try {
    writeNew(join(directory, HOST_KEY_FILE), hostKey);
  } catch (error) {
    // Half a gateway would stand in the way of the next attempt.
    unlinkSync(first);
    throw error;
  }
  return keysOf(privateKey, hostKey, publicLineOf(hostKey) as string);
}

/** The text of a private file, if nobody else can read it. */
function readPrivate(path: string): string {
  const file = openSync(path, "r");
  try {
    // Asked of the open file, so that it is the one that is read.
    const found = fstatSync(file);
    if (!found.isFile()) {
      throw new Error(`${path} is not a file`);
    }
    if (process.platform !== "win32" && (found.mode & 0o077) !== 0) {
      throw new Error(`${path} can be read by others: chmod 600 ${path}`);
    }
    if (found.size > MAX_FILE_BYTES) {
      throw new Error(`${path} is too large for a key`);
    }
    return readFileSync(file, "utf8");
  } finally {
    closeSync(file);
  }
}

/** The key in `pem`, or nothing if it holds none that can be read without a passphrase. */
function privateKeyOf(pem: string): KeyObject | undefined {
  try {
    return createPrivateKey(pem);
  } catch {
    return undefined;
  }
}

/**
 * Read both keys.
 *
 * @throws {Error} For one that is not there, that is no such key, or that
 *   others can read.
 */
export function loadKeys(directory: string): GatewayKeys {
  const [passFile, hostFile] = [join(directory, PASS_KEY_FILE), join(directory, HOST_KEY_FILE)];
  const [passPem, hostKey] = [readPrivate(passFile), readPrivate(hostFile)];
  const passKey = privateKeyOf(passPem);
  if (passKey === undefined) {
    throw new Error(`${passFile} holds no private key without a passphrase`);
  }
  if (passKey.asymmetricKeyDetails?.namedCurve !== CURVE) {
    throw new Error(`${passFile} must hold a P-256 key`);
  }
  const line = publicLineOf(hostKey);
  if (line === undefined) {
    throw new Error(`${hostFile} holds no OpenSSH private key without a passphrase`);
  }
  if (!line.startsWith("ssh-ed25519 ")) {
    throw new Error(`${hostFile} must hold an Ed25519 key`);
  }
  return keysOf(passKey, hostKey, line);
}
