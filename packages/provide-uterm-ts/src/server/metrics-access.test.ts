//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who may read the server's counters: whoever has a login, in every `auth.mode`. */

import { afterEach, describe, expect, it, vi } from "vitest";
import { anonymousPrincipal, encodeJwt } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { NOW, serve } from "../testing/served.ts";
import { built } from "../testing/sharing.ts";
import { known, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { WebhookIdentity } from "./webhook-identity.ts";

interface Row {
  mode: string;
  api_keys: boolean;
  caller: string;
  path: string;
  status: number;
}

const { rows: ROWS } = loadGolden<{ rows: Row[] }>("metricsroutes_golden.json");

const MODES: Readonly<Record<string, Record<string, unknown>>> = {
  jwt: JWT_AUTH,
  dev_token: { worker_bearer_token: WORKER_TOKEN },
  header: { header_mode_acknowledged: true, worker_bearer_token: WORKER_TOKEN },
  api_key: { worker_bearer_token: WORKER_TOKEN },
  webhook: {
    identity_provider: "webhook",
    webhook_idp_url: "https://idp.example/who",
    webhook_idp_secret: "k".repeat(40),
    worker_bearer_token: WORKER_TOKEN,
  },
};

afterEach(() => {
  vi.restoreAllMocks();
});

describe("the counters", () => {
  it.each(ROWS)("$path in mode $mode, keys $api_keys, for $caller", async (row) => {
    // An identity webhook that knows one login.
    vi.spyOn(WebhookIdentity.prototype, "principal").mockImplementation(async ({ headers }) =>
      headers.get("authorization") === "Bearer vera" ? known("vera", ["viewer"]) : anonymousPrincipal(),
    );
    const auth = { ...MODES[row.mode], mode: row.mode, api_keys_enabled: row.api_keys };
    const { server, app } = built(() => serve([], { auth }));
    const [key] = app.apiKeys.createForTenant("acme", "monitoring", { scopes: new Set(["viewer"]) });
    const claims = { iss: "provide-uterm", aud: "provide-uterm-server", iat: NOW, exp: NOW + 600 };
    const logins: Record<string, Record<string, string>> = {
      header: { "x-uterm-principal": "vera", "x-uterm-role": "viewer" },
      webhook: { authorization: "Bearer vera" },
      dev_token: { authorization: `Bearer ${server.token}` },
    };
    const token = encodeJwt({ sub: "vera", roles: ["viewer"], ...claims }, JWT_SECRET);
    const callers: Record<string, Record<string, string>> = {
      nobody: {},
      "a made-up token": { authorization: "Bearer nobody.knows.it" },
      "a made-up key": { "x-api-key": "nobody-knows-it" },
      "a login": logins[row.mode] ?? { authorization: `Bearer ${token}` },
      "a viewer's key": { "x-api-key": key },
      "a viewer's key as a bearer token": { authorization: `Bearer ${key}` },
    };
    const answer = await server.app.handle(
      new Request(`http://127.0.0.1${row.path}`, { headers: callers[row.caller] ?? {} }),
    );
    expect(answer.status).toBe(row.status);
  });
});
