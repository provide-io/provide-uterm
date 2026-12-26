//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The audit and the policies are told whose tenant it is: a name means somebody within one alone. */

import { describe, expect, it, vi } from "vitest";
import { fanOutGroup } from "../fanout/index.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, NOW, serve } from "../testing/served.ts";
import { built, HEADER_AUTH } from "../testing/sharing.ts";
import { joinBrowser, joinWorker } from "../testing/socket-harness.ts";
import { fanOutControllerOf } from "./fanout-controller.ts";
import { WebhookFanOutPolicyGate } from "./fanout-policy.ts";
import type { InputPolicyContext } from "./input-policy.ts";
import { DENY, type PolicyDecision } from "./policy-webhook.ts";

const by = (name: string, role: string, tenant?: string) => ({
  "x-uterm-principal": name,
  "x-uterm-role": role,
  ...(tenant !== undefined && { "x-uterm-tenant": tenant }),
});
const ALLOW: PolicyDecision = { ...DENY, action: "allow" };
const ROOT = by("root", "admin");
const BOSS = by("boss", "admin", "acme");
const SESSIONS = [
  { session_id: "one", tenant_id: "acme" },
  { session_id: "two", tenant_id: "globex" },
  { session_id: "three", tenant_id: "acme" },
  { session_id: "four" },
].map((session) => ({ ...session, visibility: "operator" }));

/** A server, and what it writes down of `action`: who, their tenant, which session, and its tenant. */
function audited(document: Record<string, unknown> = {}) {
  const { logger, events } = recording();
  const { server, app } = built(() => serve(SESSIONS, { ...HEADER_AUTH, ...document }, { logger }));
  const entries = (action: string) => events("audit_event").filter((event) => event.action === action);
  const written = (action: string) =>
    entries(action).map((one) => [one.principal, one.tenant_id, one.session_id, one.session_tenant_id]);
  return { server, app, entries, written };
}

describe("the audit", () => {
  it("tells two people of one name apart, and the session from whoever does something to it", async () => {
    const { server, written } = audited();
    const people = [
      ["a", by("alice", "admin", "acme")],
      ["b", by("alice", "admin", "globex")],
      ["c", by("alice", "admin")],
    ] as const;
    for (const [session_id, who] of people) {
      expect((await ask(server, "POST", "/api/sessions", { session_id, auto_start: false }, who)).status).toBe(200);
      expect((await ask(server, "DELETE", `/api/sessions/${session_id}`, undefined, who)).status).toBe(200);
    }
    expect((await ask(server, "DELETE", "/api/sessions/one", undefined, ROOT)).status).toBe(200);
    const entries = [
      ["alice", "acme", "a", "acme"],
      ["alice", "globex", "b", "globex"],
      ["alice", null, "c", null],
    ];
    expect(written("session.create")).toEqual(entries);
    // Whoever runs the server is of no tenant, whatever the session is of.
    expect(written("session.delete")).toEqual([...entries, ["root", null, "one", "acme"]]);
  });

  it("has one entry for each tenant of what is deleted in bulk", async () => {
    const { server, entries, written } = audited();
    expect(await ask(server, "DELETE", "/api/sessions", { filter: {} }, ROOT)).toEqual({
      status: 200,
      body: { deleted: 4 },
    });
    expect(written("session.bulk_delete")).toEqual([
      ["root", null, "one,three", "acme"],
      ["root", null, "two", "globex"],
      ["root", null, "four", null],
    ]);
    expect(entries("session.bulk_delete").map(({ detail }) => detail)).toEqual(
      [2, 1, 1].map((count) => ({ count, filter: {} })),
    );
  });

  it("names a key that is revoked with its tenant", async () => {
    const { server, entries } = audited({ auth: { ...HEADER_AUTH.auth, api_keys_enabled: true } });
    const { body } = await ask(server, "POST", "/api/keys", { name: "ci", scopes: ["viewer"] }, BOSS);
    expect((await ask(server, "GET", "/api/sessions", undefined, { "x-api-key": body.key })).status).toBe(200);
    expect((await ask(server, "DELETE", `/api/keys/${body.key_id}`, undefined, ROOT)).status).toBe(200);
    expect(entries("api_key.revoke")).toMatchObject([
      { principal: "root", tenant_id: null, detail: { key_id: body.key_id, tenant_id: "acme" } },
    ]);
    expect(entries("auth.success")).toMatchObject([{ principal: body.key_id, tenant_id: "acme" }]);
  });

  it("has nothing of somebody elsewhere who was told that there is no such session", async () => {
    const { server, written } = audited();
    const stranger = by("boss", "admin", "globex");
    expect((await ask(server, "DELETE", "/api/sessions/one", undefined, stranger)).status).toBe(404);
    expect(written("session.delete")).toEqual([]);
  });
});

describe("a policy", () => {
  const known = (name: string, tenant: string | null) => ({
    subject_id: name,
    tenant_id: tenant,
    roles: new Set(["admin"]),
    scopes: new Set<string>(),
    claims: {},
    admin_session_scope: null,
  });

  it.each([
    ["of the tenant", "acme"],
    ["of none", null],
  ])("is told whose keystroke it is, when that is somebody %s", async (_who, tenant) => {
    const interceptInput = vi.fn(async (_data: string, _context: InputPolicyContext) => ALLOW);
    const { app } = built(() => serve(SESSIONS, HEADER_AUTH, { inputPolicy: { interceptInput } }));
    const worker = await joinWorker(app.hub, "one");
    const browser = await joinBrowser(app.hub, { workerId: "one", principal: known("ann", tenant) });
    await browser.say({ type: "hijack_request" });
    await browser.say({ type: "input", data: "ls\r" });
    await vi.waitFor(() => expect(interceptInput).toHaveBeenCalled());
    expect(interceptInput.mock.calls.map(([data, context]) => [data, context])).toEqual([
      ["ls\r", expect.objectContaining({ clientId: "ann", tenantId: tenant, sessionTenantId: "acme" })],
    ]);
    await browser.leave();
    await worker.leave();
  });

  it("is told of every tenant that a fan-out reaches", async () => {
    const asked = vi.spyOn(WebhookFanOutPolicyGate.prototype, "interceptFanout").mockResolvedValue(DENY);
    const governance = { policy_webhook_url: "https://policy.example.test/" };
    const { app } = built(() => serve(SESSIONS, { ...HEADER_AUTH, governance }));
    const root = known("root", null);
    const controller = fanOutControllerOf(app);
    const [groupId, workerIds] = ["g", ["one", "two", "four"]];
    await controller.createGroup(
      fanOutGroup({ groupId, name: "all", workerIds, createdBy: "/root", createdAt: NOW }),
      "/root",
    );
    await controller.send(groupId, "ls\r", root);
    expect(asked.mock.calls.map(([, context]) => context)).toEqual([
      expect.objectContaining({
        client_id: "root",
        tenant_id: null,
        metadata: expect.objectContaining({ session_tenant_ids: { one: "acme", two: "globex", four: null } }),
      }),
    ]);
    asked.mockRestore();
  });
});
