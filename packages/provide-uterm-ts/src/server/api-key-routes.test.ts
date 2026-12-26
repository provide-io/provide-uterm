//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Handing out API keys, listing them, and taking them back. */

import { describe, expect, it } from "vitest";
import { encodeJwt } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, NOW, OPERATOR, serve } from "../testing/served.ts";

interface Row {
  name: string;
  method: string;
  path: string;
  body: string | null;
  status: number;
  detail: string | null;
}

const { unusable } = loadGolden<{ unusable: Row[] }>("security_requests_golden.json");
const rows = unusable.filter(({ path }) => path === "/api/keys");

const { api_key: MADE } = loadGolden<{
  api_key: {
    tenant: string | null;
    body: Record<string, unknown>;
    status: number;
    detail: string | null;
    tenant_id: string | null;
    logs_in: number | null;
  }[];
}>("serverlogins_golden.json");

const KEYS = { auth: { ...JWT_AUTH, api_keys_enabled: true } };
const VIEWING = { name: "k", scopes: ["viewer"] };

/** An admin of one tenant. */
const adminOf = (tenant: string | null) => {
  const claims = {
    sub: `root-${tenant}`,
    roles: ["admin"],
    ...(tenant === null ? {} : { tenant_id: tenant }),
    iss: "provide-uterm",
  };
  const token = encodeJwt({ ...claims, aud: "provide-uterm-server", exp: NOW + 60 }, JWT_SECRET);
  return { Authorization: `Bearer ${token}` };
};

describe("a request for a key", () => {
  it("replays every row", () => expect(rows).toHaveLength(5));

  it.each(rows)("$name", async ({ method, path, body, status, detail }) => {
    const answer = await ask(serve([], KEYS), method, path, body ?? undefined, adminOf("acme"));
    expect(answer.status).toBe(status);
    expect(answer.body.detail ?? null).toBe(detail);
  });

  it.each([
    [{ scopes: ["viewer"] }, "name is required"],
    [{ name: " ", scopes: ["viewer"] }, "name is required"],
    [{ name: "k" }, "scopes is required"],
    [{ name: "k", scopes: "viewer" }, "scopes must be a list of role scopes"],
    [{ name: "k", scopes: [" "] }, "scopes must include at least one role scope"],
    [
      { name: "k", scopes: ["viewer", "root", "Admin"] },
      "invalid role scopes: Admin, root (allowed: admin, operator, viewer)",
    ],
    [{ ...VIEWING, tenant_id: "acme" }, "tenant_id is server-assigned and cannot be supplied"],
    ["[]", "request body must be a JSON object"],
  ])("%j is refused", async (body, detail) => {
    expect(await ask(serve([], KEYS), "POST", "/api/keys", body)).toEqual({ status: 422, body: { detail } });
  });

  it.each(MADE)("by an admin of $tenant, for $body: $status", async (row) => {
    const server = serve([], KEYS);
    const { status, body } = await ask(server, "POST", "/api/keys", row.body, adminOf(row.tenant));
    expect([status, body.detail ?? null, body.tenant_id ?? null]).toEqual([row.status, row.detail, row.tenant_id]);
    const logsIn = body.key && (await ask(server, "GET", "/api/sessions", undefined, { "X-API-Key": body.key })).status;
    expect(logsIn ?? null).toBe(row.logs_in);
    expect((await ask(server, "GET", "/api/keys")).body).toHaveLength(row.status === 200 ? 1 : 0);
  });

  it("hands the key out once, and writes down who asked", async () => {
    const log = recording();
    const server = serve([], KEYS, { logger: log.logger });
    const body = { name: null, scopes: ["viewer", " admin", "viewer"], expires_in_s: 61.9 };
    const made = await ask(server, "POST", "/api/keys", body, adminOf("acme"));
    const { key, key_id: keyId } = made.body;
    expect(key).toMatch(/^[\w-]{43}$/);
    const known = {
      key_id: expect.stringMatching(/^[0-9a-f]{16}$/),
      name: "None",
      tenant_id: "acme",
      scopes: ["admin", "viewer"],
      created_at: NOW,
      expires_at: NOW + 61,
    };
    expect(made).toEqual({ status: 200, body: { key, ...known } });
    const listed = await ask(server, "GET", "/api/keys");
    expect(listed.body).toEqual([{ ...known, last_used_at: null, revoked: false }]);
    expect(log.events("audit_event")).toContainEqual({
      action: "api_key.create",
      principal: "root-acme",
      tenant_id: "acme",
      session_id: "",
      session_tenant_id: null,
      source_ip: "unknown",
      detail: { key_id: keyId, name: "None", tenant_id: "acme" },
    });
    // Nowhere but in that answer.
    expect(JSON.stringify([listed.body, log.lines])).not.toContain(key);
  });
});

describe("taking a key back", () => {
  it("ends it, and is written down", async () => {
    const log = recording();
    const server = serve([], KEYS, { logger: log.logger });
    const { key_id: keyId } = (await ask(server, "POST", "/api/keys", VIEWING, adminOf("acme"))).body;
    expect(await ask(server, "DELETE", `/api/keys/${keyId}`)).toEqual({
      status: 200,
      body: { ok: true, key_id: keyId },
    });
    expect((await ask(server, "GET", "/api/keys")).body).toMatchObject([{ key_id: keyId, revoked: true }]);
    expect(log.events("audit_event")).toContainEqual(
      expect.objectContaining({
        action: "api_key.revoke",
        session_id: "",
        detail: { key_id: keyId, tenant_id: "acme" },
      }),
    );
    const unknown = { status: 404, body: { detail: "unknown key: nobody" } };
    expect(await ask(server, "DELETE", "/api/keys/nobody")).toEqual(unknown);
  });
});

describe("whose keys they are", () => {
  it("is for admins only, and only where there are keys", async () => {
    for (const [method, path] of [
      ["POST", "/api/keys"],
      ["GET", "/api/keys"],
      ["DELETE", "/api/keys/x"],
    ] as const) {
      const body = method === "POST" ? VIEWING : undefined;
      expect(await ask(serve([], KEYS), method, path, body, OPERATOR)).toEqual({
        status: 403,
        body: { detail: "admin role required" },
      });
      expect(await ask(serve([]), method, path, body, ADMIN)).toEqual({
        status: 403,
        body: { detail: "API key management is disabled" },
      });
    }
  });

  it("is the tenant's of whoever asked, which no other tenant sees or revokes", async () => {
    const server = serve([], KEYS);
    const [acme, globex] = [adminOf("acme"), adminOf("globex")];
    const { key_id: keyId, tenant_id: tenant } = (await ask(server, "POST", "/api/keys", VIEWING, acme)).body;
    expect(tenant).toBe("acme");
    expect((await ask(server, "GET", "/api/keys", undefined, globex)).body).toEqual([]);
    expect((await ask(server, "DELETE", `/api/keys/${keyId}`, undefined, globex)).status).toBe(404);
    expect((await ask(server, "GET", "/api/keys", undefined, acme)).body).toMatchObject([{ key_id: keyId }]);
    expect((await ask(server, "DELETE", `/api/keys/${keyId}`, undefined, acme)).status).toBe(200);
    // A revoked key is gone for its tenant, and on record for the admin of them all.
    expect((await ask(server, "GET", "/api/keys", undefined, acme)).body).toEqual([]);
    expect((await ask(server, "GET", "/api/keys")).body).toMatchObject([{ key_id: keyId, revoked: true }]);
  });
});
