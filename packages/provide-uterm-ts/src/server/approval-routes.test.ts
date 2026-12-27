//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Deciding a command that the input policy holds, over HTTP.
 *
 * Every command here is held by a running server whose policy holds
 * everything, so what is decided is what a lease holder really typed.
 */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import { ControlFrameDecoder } from "../control-channel/index.ts";
import { InMemoryApprovalStore } from "../hub/index.ts";
import { encodeJwt } from "../serverauth/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { startRouteSessions } from "../testing/route-sessions.ts";
import { bootstrapServer } from "./bootstrap.ts";

const { decisions } = loadGolden<{
  decisions: {
    decision: string;
    submitter_tenant: string | null;
    submitter: string;
    decider_tenant: string | null;
    decider: string;
    http_status: number;
    body: Record<string, unknown>;
    status_after: string;
  }[];
}>("approvals_golden.json");

const NOW = 1_700_000_000;
const BASE = "http://127.0.0.1:0";

/** The tenant of the session, and of those who are in one. */
interface Tenants {
  session?: string | null;
  of?: Readonly<Record<string, string | null>>;
}

/** A server that holds what is typed, with one command of `submitter` held as `r0`. */
async function holding(submitter = "alice", requestId = "r0", tenants: Tenants = {}) {
  let now = NOW;
  const server = bootstrapServer({
    document: {
      auth: JWT_AUTH,
      sessions: [{ session_id: "one", input_mode: "hijack", tenant_id: tenants.session ?? null }],
    },
    now: () => now,
    inputPolicy: { interceptInput: async () => ({ action: "hold", timeoutS: 60, requestId }) },
  });
  await startRouteSessions(server);
  const typed: string[] = [];
  const state = must(server.hub.registry.get("one"), "the session");
  state.workerWs = {
    sendText: async (payload) => {
      for (const event of new ControlFrameDecoder().feed(payload)) {
        typed.push("data" in event ? String(event.data) : "");
      }
    },
  };
  const call = async (
    who: string,
    method: string,
    path: string,
    body?: object,
    roles = ["admin"],
    tenant = tenants.of?.[who],
  ) => {
    const token = encodeJwt(
      {
        sub: who,
        tenant_id: tenant ?? undefined,
        roles,
        iss: "provide-uterm",
        aud: "provide-uterm-server",
        iat: now,
        exp: now + 600,
      },
      JWT_SECRET,
    );
    const answer = await server.app.handle(
      new Request(`${BASE}${path}`, {
        method,
        headers: who === "" ? {} : { Authorization: `Bearer ${token}`, "content-type": "application/json" },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      }),
    );
    return { status: answer.status, body: await answer.json(), allow: answer.headers.get("allow") };
  };
  const { body } = await call(submitter, "POST", "/worker/one/hijack/acquire", { lease_s: 600 });
  const { hijack_id: lease } = body as { hijack_id: string };
  const sent = await call(submitter, "POST", `/worker/one/hijack/${lease}/send`, { keys: "sudo ls\n" });
  expect(sent.status).toBe(202);
  return {
    ...server,
    state,
    typed: () => typed.join(""),
    call,
    later: (seconds: number) => {
      now += seconds;
    },
  };
}

const HELD = {
  id: "r0",
  worker_id: "one",
  group_id: null,
  is_fanout: false,
  submitter_id: "alice",
  submitter_tenant_id: null,
  command: "sudo ls\n",
  status: "pending",
  created_at: NOW,
  expires_at: NOW + 60,
};

describe("deciding a held command", () => {
  it("replays every decision", () => expect(decisions).toHaveLength(16));

  const named = decisions.map((row) => ({
    ...row,
    name: `${row.decision} by ${row.decider} of ${row.decider_tenant} of what ${row.submitter} of ${row.submitter_tenant} typed`,
  }));
  it.each(named)("$name", async ({ submitter_tenant, decider_tenant, ...row }) => {
    const session = (submitter_tenant ?? decider_tenant) ? "acme" : null;
    // Nobody of another tenant types in it. Had they done so, they would be somebody else all the same.
    const add = InMemoryApprovalStore.prototype.add;
    const stored = vi.spyOn(InMemoryApprovalStore.prototype, "add").mockImplementation(function (this: never, held) {
      return add.call(this, { ...held, submitterTenantId: submitter_tenant });
    });
    onTestFinished(() => stored.mockRestore());
    const typist = submitter_tenant === "globex" ? "acme" : submitter_tenant;
    const server = await holding(row.submitter, "r0", { session, of: { [row.submitter]: typist } });
    if (submitter_tenant !== "globex") {
      expect(stored.mock.calls[0]?.[0].submitterTenantId).toBe(submitter_tenant);
    }
    const path = `/api/approvals/r0/${row.decision}`;
    const answer = await server.call(row.decider, "POST", path, undefined, ["admin"], decider_tenant);
    expect([answer.status, answer.body]).toEqual([row.http_status, row.body]);
    expect(server.hub.approvals.get("r0")?.status).toBe(row.status_after);
    expect(server.typed()).toBe(row.status_after === "approved" ? "sudo ls\n" : "");
    expect(server.state.hijackSession?.awaitingApproval).toBe(row.status_after === "pending" ? "r0" : undefined);
  });

  it("happens once", async () => {
    const server = await holding();
    await server.call("bob", "POST", "/api/approvals/r0/approve");
    for (const decision of ["approve", "reject"]) {
      expect(await server.call("bob", "POST", `/api/approvals/r0/${decision}`)).toMatchObject({
        status: 400,
        body: { detail: "Approval request is not pending" },
      });
    }
    expect(server.typed()).toBe("sudo ls\n");
  });

  it("is too late when the time is up, and the lease can type again", async () => {
    const server = await holding();
    server.later(60);
    expect(await server.call("bob", "POST", "/api/approvals/r0/approve")).toMatchObject({
      status: 400,
      body: { detail: "Approval request is not pending" },
    });
    expect(server.hub.approvals.get("r0")?.status).toBe("timeout");
    expect(server.state.hijackSession?.awaitingApproval).toBeUndefined();
    expect(server.typed()).toBe("");
  });

  it("says why an approved command could not be typed", async () => {
    const server = await holding();
    server.state.workerWs = undefined;
    expect(await server.call("bob", "POST", "/api/approvals/r0/approve")).toMatchObject({
      status: 409,
      body: { detail: "Approval delivery refused: no_worker" },
    });
    expect(server.hub.approvals.get("r0")?.status).toBe("refused");
  });

  it("finds a command by the name its policy gave it, whatever is in it", async () => {
    const spaced = await holding("alice", "ticket 7/b");
    const path = `/api/approvals/${encodeURIComponent("ticket 7/b")}/approve`;
    expect((await spaced.call("bob", "POST", path)).status).toBe(200);
    const odd = await holding("alice", "50%zz");
    expect((await odd.call("bob", "POST", "/api/approvals/50%zz/approve")).status).toBe(200);
  });

  it("lets whoever typed it read why it was rejected", async () => {
    const { hub, call } = await holding();
    const resolve = vi.spyOn(hub.approvalFlow, "resolve");
    expect((await call("bob", "POST", "/api/approvals/r0/reject?reason=not%20now")).status).toBe(200);
    expect(resolve).toHaveBeenCalledExactlyOnceWith("one", "r0", false, "not now");
  });

  it("says what went wrong after an approved command was typed", async () => {
    const { hub, call } = await holding();
    vi.spyOn(hub.approvalFlow, "resolve").mockResolvedValueOnce({ delivered: true, detail: "replay_blocked" });
    const { status, body } = await call("bob", "POST", "/api/approvals/r0/approve");
    expect([status, body]).toEqual([200, { status: "approved", detail: "replay_blocked" }]);
  });

  it("answers about a command nobody holds", async () => {
    const server = await holding();
    for (const decision of ["approve", "reject"]) {
      expect(await server.call("bob", "POST", `/api/approvals/r1/${decision}`)).toMatchObject({
        status: 404,
        body: { detail: "Approval request not found" },
      });
    }
  });
});

describe("listing what waits", () => {
  it("shows each command that still does", async () => {
    const server = await holding();
    expect(await server.call("bob", "GET", "/api/approvals")).toMatchObject({ status: 200, body: [HELD] });
    await server.call("bob", "POST", "/api/approvals/r0/reject");
    expect((await server.call("bob", "GET", "/api/approvals")).body).toEqual([]);
  });

  it("shows nothing whose time is up", async () => {
    const server = await holding();
    server.later(61);
    expect((await server.call("bob", "GET", "/api/approvals")).body).toEqual([]);
    expect(server.state.hijackSession?.awaitingApproval).toBeUndefined();
  });
});

describe("who may ask", () => {
  const routes = [
    ["GET", "/api/approvals", "GET"],
    ["POST", "/api/approvals/r0/approve", "POST"],
    ["POST", "/api/approvals/r0/reject", "POST"],
  ] as const;

  it.each(routes)("only an admin: %s %s", async (method, path) => {
    const server = await holding();
    expect(await server.call("", method, path)).toMatchObject({
      status: 401,
      body: { detail: "authentication required" },
    });
    expect(await server.call("carol", method, path, undefined, ["operator"])).toMatchObject({
      status: 403,
      body: { detail: "Admin role required" },
    });
    expect(server.hub.approvals.get("r0")?.status).toBe("pending");
  });

  it.each(routes)("with the right verb: %s %s", async (_method, path, allow) => {
    const server = await holding();
    expect(await server.call("", "PUT", path)).toEqual({ status: 405, body: { detail: "Method Not Allowed" }, allow });
  });

  it.each(["/api/approvals/", "/api/approvals/r0", "/api/approvals/r0/approve/x", "/x/api/approvals/r0/approve"])(
    "and nothing answers at %s",
    async (path) => {
      expect((await (await holding()).call("bob", "GET", path)).status).toBe(404);
    },
  );
});
