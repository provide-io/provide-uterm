//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** An SSH gateway of a test's own, and the people whose keys it has seen. */

import { generateKeyPairSync } from "node:crypto";
import { vi } from "vitest";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import type { GatewayConfig } from "../serverconfig/index.ts";
import { makePass, type PassDoor, passAudience } from "../sshlogin/index.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { ask, madeEarlier, NOW, serve } from "./served.ts";
import { as, HEADER_AUTH } from "./sharing.ts";

/** Where the servers with a gateway are. */
export const PUBLIC_URL = "https://uterm.example";

/** The lines of two keys. Nobody holds their private halves. */
export const KEY_LINES = [
  "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMnke961IKpTCtGxfEnn7mTKCwMF9g82XbWP7yh9EuzW laptop@example",
  "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAICJphEmHPAqOL5kokLdSFhXkCCWBzaTbeLO7q4Ih/5ou other@example",
] as const;
/** The fingerprint of the first. */
export const FINGERPRINT = "SHA256:CTwNg0kkB1F8e27RCrIyGuo9IPI/Imqgm8TR//IbGCs";

/** A gateway. */
export interface TestGateway {
  config: GatewayConfig;
  /** The headers of one request at `door`. */
  pass(door: PassDoor, more?: { sessionId?: string; now?: number; fingerprint?: string }): Record<string, string>;
}

/** A gateway with a key of its own. */
export function testGateway(id = "office", more: Partial<GatewayConfig> = {}): TestGateway {
  const { publicKey, privateKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const pem = publicKey.export({ type: "spki", format: "pem" }).toString();
  return {
    config: { id, public_key: pem, ...more },
    pass: (door, { sessionId, now = NOW, fingerprint = FINGERPRINT } = {}) => ({
      authorization: makePass(privateKey, {
        gateway: id,
        audience: passAudience(PUBLIC_URL),
        door,
        fingerprint,
        address: "192.0.2.7",
        now,
        ...(sessionId !== undefined && { sessionId }),
      }),
    }),
  };
}

/** A server with one public session and these gateways, which has run for a minute. */
export function serveGateways(
  gateways: readonly TestGateway[],
  document: Record<string, unknown> = {},
  options: Parameters<typeof serve>[2] = {},
): BootstrappedServer {
  const { auth, ...more } = document;
  const known = { ...HEADER_AUTH.auth, gateways: gateways.map(({ config }) => config), ...(auth as object) };
  const whole = { auth: known, server: { public_base_url: PUBLIC_URL }, ...more };
  return madeEarlier((now) => serve([{ session_id: "s1" }], whole, { ...options, now }), options.now);
}

/** What a server answers with and without each setting about its gateways. */
export const GATEWAY_PROBES: Record<string, () => AuthProbe> = {
  "auth.gateways": () => {
    const office = testGateway();
    return {
      given: { server: { public_base_url: PUBLIC_URL } },
      set: { auth: { gateways: [office.config] } },
      ask: async (server) => {
        const later = Date.now() + 60_000;
        const clock = vi.spyOn(Date, "now").mockReturnValue(later);
        try {
          const pass = office.pass("key", { now: later / 1000 });
          return (await ask(server, "POST", "/api/gateway/key", undefined, pass)).body;
        } finally {
          clock.mockRestore();
        }
      },
      answers: [{ detail: "Not Found" }, { known: false }],
    };
  },
  "auth.ssh_key_max_idle_days": () => ({
    given: { server: { public_base_url: PUBLIC_URL }, auth: { ...HEADER_AUTH.auth, gateways: [testGateway().config] } },
    set: { auth: { ssh_key_max_idle_days: 1 } },
    ask: async (server) => {
      await ask(server, "POST", "/api/ssh-keys", { public_key: KEY_LINES[0], name: "laptop" }, as("alice", "viewer"));
      const later = Date.now() + 2 * 86_400_000;
      const clock = vi.spyOn(Date, "now").mockReturnValue(later);
      try {
        return (await ask(server, "GET", "/api/ssh-keys?all=1", undefined, as("root", "admin"))).body[0].refused;
      } finally {
        clock.mockRestore();
      }
    },
    answers: [null, "idle_key"],
  }),
};
