//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Whose a REST lease is, from the moment there is one.
 *
 * Each recorded release arrives while the acquire is still announcing the
 * lease, which is before its caller has been told it holds anything.
 */

import { describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { type HijackPrincipal, handleHijackRequest } from "./hijack-routes.ts";
import { SessionHub } from "./session-hub.ts";

const { hijack_lease: rows } = loadGolden<{
  hijack_lease: {
    name: string;
    acquired_by: string | null;
    requester: string;
    session_owner: string;
    admin: boolean;
    tenant: string;
    requester_tenant: string | null;
    status: number;
  }[];
}>("security_identity_golden.json");

const WORKER = "s1";

/** Somebody the gate lets take a lease on this session, and an admin of no other. */
function sessionAdmin(subject: string, tenant: string | null = null): HijackPrincipal {
  return {
    subject_id: subject,
    tenant_id: tenant,
    roles: new Set(["admin"]),
    scopes: new Set(["*"]),
    admin_session_scope: WORKER,
  };
}

function harness(owner: string, tenant: string | null = null) {
  const { registry } = bootstrapServer({
    document: {
      auth: JWT_AUTH,
      sessions: [{ session_id: WORKER, owner, tenant_id: tenant, input_mode: "hijack", auto_start: false }],
    },
  });
  const hub = new SessionHub();
  hub.registerWorker(WORKER, { sendText: async () => undefined }, "hijack");
  const ask = async (principal: HijackPrincipal, path: string): Promise<Response> =>
    (await handleHijackRequest(
      new Request(`http://127.0.0.1:0/worker/${WORKER}/hijack/${path}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: "{}",
      }),
      { hub, registry, principal, authenticated: true },
    )) as Response;
  return { hub, ask };
}

describe("a lease released while it is being announced", () => {
  it("replays every row", () => expect(rows).toHaveLength(10));

  it.each(rows)("$name", async ({ acquired_by, requester, requester_tenant, session_owner, tenant, admin, status }) => {
    const { hub, ask } = harness(session_owner, tenant);
    const releaser = { ...sessionAdmin(requester, requester_tenant), admin_session_scope: admin ? null : WORKER };
    const statuses: number[] = [];
    vi.spyOn(hub.router, "broadcastHijackState").mockImplementation(async () => {
      const lease = hub.registry.get(WORKER)?.hijackSession;
      if (statuses.length > 0 || lease === undefined) {
        return;
      }
      statuses.push(0);
      statuses[0] = (await ask(releaser, `${lease.hijackId}/release`)).status;
    });

    if (acquired_by === null) {
      // The routes always know who is asking, so nobody comes from the hub's
      // own callers.
      await hub.lease.tryAcquireRest(WORKER, { owner: "o", leaseSeconds: 60, hijackId: "ab", now: hub.monotonic() });
      await hub.router.broadcastHijackState(WORKER);
    } else {
      expect((await ask(sessionAdmin(acquired_by, tenant), "acquire")).status).toBe(200);
    }

    expect(statuses).toEqual([status]);
  });

  it("is refused to a session's stranger even when the session has no owner", async () => {
    const { hub, ask } = harness("");
    const { hijack_id } = (await (await ask(sessionAdmin("alice"), "acquire")).json()) as { hijack_id: string };
    const refused = await ask(sessionAdmin("mallory"), `${hijack_id}/release`);
    expect(refused.status).toBe(403);
    expect(await refused.json()).toEqual({ error: "Not the lease owner." });
    expect(hub.registry.get(WORKER)?.hijackSession?.acquiredBy).toBe("/alice");
  });
});
