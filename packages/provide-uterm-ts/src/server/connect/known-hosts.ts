//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The SSH host keys a file vouches for.
 *
 * OpenSSH's `known_hosts`: plain, wildcard, negated, `[host]:port` and hashed
 * names, and `@revoked` keys, which no host may have. A file with a line that
 * cannot be read is refused as a whole: that line could be a revocation.
 */

import { createHash, createHmac } from "node:crypto";
import { SSH_REMOTE_PORT } from "../../defaults/index.ts";

/** Asks of a server's name and port whether a line is about it. */
type Names = (host: string, port: number) => boolean;

interface Entry {
  revoked: boolean;
  names: Names;
  type: string;
  key: string;
}

/** A name that is not written out: `|1|salt|hash`. */
const HASHED = /^\|1\|([A-Za-z0-9+/]+=*)\|([A-Za-z0-9+/]+=*)$/;

/** `[name]:port`. Without brackets a name goes with the usual port. */
const WITH_PORT = /^\[([^\]]+)\](?::(\d+))?$/;

const BASE64 = /^[A-Za-z0-9+/]+={0,2}$/;

/** Whether `text` is what `glob` describes: `*` is any run of characters, `?` any one. */
function globMatches(glob: string, text: string): boolean {
  let g = 0;
  let t = 0;
  let star = -1;
  let from = 0;
  while (t < text.length) {
    if (glob[g] === "*") {
      star = g++;
      from = t;
    } else if (g < glob.length && (glob[g] === "?" || glob[g] === text[t])) {
      g += 1;
      t += 1;
    } else if (star >= 0) {
      // The last star takes one more. Never an earlier one, so this ends.
      g = star + 1;
      t = ++from;
    } else {
      return false;
    }
  }
  return /^\**$/.test(glob.slice(g));
}

function hashedName(salt: string, hash: string): Names {
  return (host, port) => {
    const name = port === SSH_REMOTE_PORT ? host : `[${host}]:${port}`;
    return createHmac("sha1", Buffer.from(salt, "base64")).update(name).digest("base64") === hash;
  };
}

function patternNames(pattern: string): Names {
  const written = WITH_PORT.exec(pattern);
  const glob = (written?.[1] ?? pattern).toLowerCase();
  const at = Number(written?.[2] ?? SSH_REMOTE_PORT);
  return (host, port) => port === at && globMatches(glob, host);
}

function namesOf(field: string): Names {
  const hashed = HASHED.exec(field);
  if (hashed !== null) {
    return hashedName(hashed[1] as string, hashed[2] as string);
  }
  const patterns = field.split(",").map((one) => ({
    not: one.startsWith("!"),
    names: patternNames(one.replace(/^!/, "")),
  }));
  return (host, port) => {
    const about = patterns.filter((one) => one.names(host, port));
    return about.length > 0 && about.every((one) => !one.not);
  };
}

/** The type a key's own bytes say it is, which begin with its length. */
function typeWithin(blob: Buffer): string {
  return blob.length < 4 ? "" : blob.subarray(4, 4 + blob.readUInt32BE(0)).toString("latin1");
}

function entryOf(line: string): Entry | undefined {
  const fields = line.split(/\s+/);
  const marker = (fields[0] as string).startsWith("@") ? fields.shift() : undefined;
  const [names, type, key] = fields;
  if (names === undefined || type === undefined || key === undefined || !BASE64.test(key)) {
    throw new Error("not a host key");
  }
  if (typeWithin(Buffer.from(key, "base64")) !== type) {
    throw new Error("not the kind of key it says");
  }
  if (marker === "@cert-authority") {
    // Vouches for certificates, and none is ever asked for.
    return undefined;
  }
  if (marker !== undefined && marker !== "@revoked") {
    throw new Error(`unknown marker ${marker}`);
  }
  return { revoked: marker !== undefined, names: namesOf(names), type, key };
}

/** The host keys that are trusted, and those that never are. */
export class KnownHosts {
  readonly #entries: readonly Entry[];

  /**
   * @throws {Error} On the first line that cannot be read, by its number.
   */
  constructor(text: string) {
    this.#entries = text.split("\n").flatMap((written, index) => {
      const line = written.trim();
      if (line === "" || line.startsWith("#")) {
        return [];
      }
      try {
        return entryOf(line) ?? [];
      } catch (error) {
        throw new Error(`line ${index + 1}: ${(error as Error).message}`);
      }
    });
  }

  /** The types of key known for a server, to ask it for one that can be checked. */
  typesFor(host: string, port: number): string[] {
    return this.#about(host, port).map((entry) => entry.type);
  }

  /** Why the key a server showed is not to be trusted, if it is not. */
  complaint(host: string, port: number, blob: Buffer): string | undefined {
    const key = blob.toString("base64");
    const shown = `${typeWithin(blob)} SHA256:${createHash("sha256").update(blob).digest("base64").replace(/=+$/, "")}`;
    if (this.#entries.some((entry) => entry.revoked && entry.key === key)) {
      return `${shown} is revoked`;
    }
    const known = this.#about(host, port);
    if (known.length === 0) {
      return `no key is known for ${host} port ${port}`;
    }
    return known.some((entry) => entry.key === key)
      ? undefined
      : `${shown} is not the key known for ${host} port ${port}`;
  }

  #about(host: string, port: number): Entry[] {
    return this.#entries.filter((entry) => !entry.revoked && entry.names(host.toLowerCase(), port));
  }
}
