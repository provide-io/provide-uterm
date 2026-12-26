//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The SSH keys a person has registered with the server.
 *
 * They are not in the shared table of routes: a server has them only when it
 * has a gateway to log in through.
 */

import type { SshKey } from "./types";
import { parseSshKey, parseSshKeyList } from "./validators";

const SSH_KEYS = "/api/ssh-keys";

/** What the server said when it did not do what it was asked, in its own words. */
export class SshKeysError extends Error {}

async function ask(method: "GET" | "POST" | "DELETE", path: string, body?: object): Promise<unknown> {
  const init: RequestInit = { method, headers: { "Content-Type": "application/json" } };
  if (body !== undefined) init.body = JSON.stringify(body);
  const response = await fetch(path, init);
  const answer: unknown = await response.json().catch(() => null);
  if (response.ok) return answer;
  const detail = (answer as { detail?: unknown } | null)?.detail;
  throw new SshKeysError(typeof detail === "string" ? detail : `the server answered ${response.status}`);
}

export async function fetchSshKeys(): Promise<SshKey[]> {
  return parseSshKeyList(await ask("GET", SSH_KEYS));
}

export async function addSshKey(publicKey: string, name: string): Promise<SshKey> {
  return parseSshKey(await ask("POST", SSH_KEYS, { public_key: publicKey, name }));
}

export async function removeSshKey(fingerprint: string): Promise<void> {
  // A fingerprint may hold a slash and a plus.
  await ask("DELETE", `${SSH_KEYS}/${encodeURIComponent(fingerprint)}`);
}
