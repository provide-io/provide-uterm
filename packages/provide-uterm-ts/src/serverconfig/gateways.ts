//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The SSH gateways people may log in through, as a configuration names them.
 *
 * Port of the Python module `provide.uterm.server.config_schema_gateway`. The
 * design is `docs/decisions/ard-ssh-gateway-login.md`.
 */

import { type AsymmetricKeyDetails, createPublicKey, type KeyObject } from "node:crypto";
import { pyRepr, pyStrip } from "../pycompat/index.ts";

/** One gateway: its name, and the key that proves a pass to be its own. */
export interface GatewayConfig {
  id: string;
  public_key: string;
  allow_admin?: boolean;
}

/** The longest a person may go without signing in before their keys are refused. */
export const MAX_KEY_MAX_IDLE_DAYS = 365;

/** Whether `text` may name a gateway. */
export function isGatewayId(text: string): boolean {
  return /^[a-z0-9][a-z0-9-]{0,62}$/.test(text);
}

/**
 * The public key of a gateway from its PEM.
 *
 * @throws {Error} If it is no P-256 public key. Whatever was given instead may
 *   be a private key, so the error does not quote it.
 */
export function loadGatewayKey(pem: string): KeyObject {
  let key: KeyObject | undefined;
  try {
    // Node would also take a private key here, and make the public one of it.
    key = /^-----BEGIN (?:RSA )?PUBLIC KEY-----/.test(pyStrip(pem)) ? createPublicKey(pyStrip(pem)) : undefined;
  } catch {
    // Then it is none.
  }
  if (key === undefined) {
    throw new Error("is not a public key in PEM");
  }
  if ((key.asymmetricKeyDetails as AsymmetricKeyDetails).namedCurve !== "prime256v1") {
    throw new Error("is not a P-256 key");
  }
  return key;
}

/**
 * Refuse a gateway whose name or key cannot be used.
 *
 * @throws {Error} Without a word of the key.
 */
export function validateGatewayConfig(input: Record<string, unknown>): void {
  const { id, public_key } = input as unknown as GatewayConfig;
  if (!isGatewayId(id)) {
    throw new Error(
      "auth.gateways: an id is 1 to 63 of a-z, 0-9 and -, and does not begin with -; " +
        `got: ${pyRepr([...id].slice(0, 80).join(""))}`,
    );
  }
  try {
    loadGatewayKey(public_key);
  } catch (error) {
    throw new Error(`auth.gateways: public_key of ${pyRepr(id)} ${(error as Error).message}`);
  }
}

/**
 * Refuse two gateways with one name, or with one key: a pass would not say which made it.
 *
 * @throws {Error} Naming them.
 */
export function checkGateways(gateways: readonly GatewayConfig[]): void {
  const ids = new Set<string>();
  const keys = new Map<string, string>();
  for (const { id, public_key } of gateways) {
    if (ids.has(id)) {
      throw new Error(`auth.gateways: the id ${pyRepr(id)} is there twice`);
    }
    ids.add(id);
    // The numbers and not the text: PEM can be written in many ways.
    const numbers = loadGatewayKey(public_key).export({ type: "spki", format: "der" }).toString("hex");
    const other = keys.get(numbers);
    if (other !== undefined) {
      throw new Error(`auth.gateways: ${pyRepr(other)} and ${pyRepr(id)} have the same public_key`);
    }
    keys.set(numbers, id);
  }
}

/** @throws {Error} If keys may not go unused for that long. */
export function checkKeyMaxIdleDays(days: number): void {
  if (days < 1 || days > MAX_KEY_MAX_IDLE_DAYS) {
    throw new Error(`auth.ssh_key_max_idle_days must be 1 to ${MAX_KEY_MAX_IDLE_DAYS}, got: ${days}`);
  }
}
