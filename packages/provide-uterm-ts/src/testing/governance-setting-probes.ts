//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server does with and without each setting of `[governance]` that names a service to be asked or told. */

import type { BootstrappedServer } from "../server/bootstrap.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { ask } from "./served.ts";

type Document = Record<string, unknown>;

/** What both ends sign with. */
const SHARED = "a-secret-of-both-ends"; // pragma: allowlist secret

/** What a service of the operator answers at `path`: yes, to whatever it is asked. */
export function governanceAnswer(path: string): { headers: Record<string, string>; body: string } {
  const body = JSON.stringify({ allow: true, action: "allow" });
  const timestamp = String(Date.now() / 1000);
  const signature = buildWebhookSignature(SHARED, Buffer.from(body), timestamp);
  return {
    headers: path.includes("/signed") ? { "X-Uterm-Timestamp": timestamp, "X-Uterm-Signature": signature } : {},
    body,
  };
}

const governance = (settings: Document): Document => ({ governance: settings });

/** The status of what only an admin may ask for, and `token`'s holder is one. */
const listed = async (server: BootstrappedServer): Promise<number> =>
  (await ask(server, "GET", "/api/approvals", undefined, { Authorization: `Bearer ${server.token}` })).status;

/**
 * The probes.
 *
 * @param engine Where the services are, each under `/governance`.
 */
export function governanceProbes(engine: () => string): Record<string, () => AuthProbe> {
  const at = (path: string) => `${engine()}/governance${path}`;
  return {
    "governance.authz_webhook_url": () => ({
      set: governance({ authz_webhook_url: `${engine()}/idp` }),
      ask: listed,
      answers: [200, 403],
    }),
    "governance.authz_webhook_secret": () => ({
      given: governance({ authz_webhook_url: at("/signed"), authz_webhook_secret: SHARED }),
      set: governance({ authz_webhook_secret: `${SHARED}-2` }),
      ask: listed,
      answers: [200, 403],
    }),
    "governance.authz_webhook_timeout_s": () => ({
      given: governance({ authz_webhook_url: at("/slow") }),
      set: governance({ authz_webhook_timeout_s: 0.05 }),
      ask: listed,
      answers: [200, 403],
    }),
  };
}
