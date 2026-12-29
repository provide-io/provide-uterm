//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who decides what a caller may do. */

import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { verifyWebhookSignature } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { type Arrived, OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, bearer, converse, NOW, serve, VIEWER } from "../testing/served.ts";
import { FakeSocket, known, settled } from "../testing/socket-harness.ts";
import { type Caller, LOCAL_AUTHORIZATION, WebhookAuthorization } from "./authorization-provider.ts";
import type { WebhookEndpoint } from "./webhook-question.ts";
import type { SocketHandler } from "./ws/connection.ts";

interface Answered {
  name: string;
  body: string;
  status: number;
  headers: Record<string, string>;
  secret: string | null;
  role: string;
}

const { webhook_allow: ALLOWS, webhook_browser_role: ROLES } = loadGolden<{
  webhook_allow: { name: string; body: string; allowed: boolean }[];
  webhook_browser_role: { now: number; cases: Answered[] };
}>("security_identity_golden.json");
const LIMITS = loadGolden<{ answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[] }>(
  "webhookanswers_golden.json",
).answer_limit.filter(({ webhook }) => webhook === "authorization");

const wire = new OutboundWire(["authz.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const URL_ = "https://authz.example/may?key=hunter2";
const SESSION = { session_id: "s1", owner: "ada", visibility: "public", connector_type: "shell" };
const PROFILE = { profile_id: "p1", owner: "ada", visibility: "private", connector_type: "shell" };
const ADA = { ...known("ada", ["viewer"]), scopes: new Set(["session.read"]), claims: { team: "a" } };
const OUTBOUND = { resolve: async () => ["10.0.0.1"], dial: wire.dialler(true), ca: wire.ca };

function engine(more: Partial<WebhookEndpoint> = {}) {
  const log = recording();
  const endpoint = { ...OUTBOUND, url: URL_, timeoutS: 5, now: () => NOW, ...more };
  return { log, authorization: new WebhookAuthorization(endpoint, log.logger) };
}

const saying = (answer: unknown) => {
  wire.answer = () => ({ body: JSON.stringify(answer) });
};

describe("the policy engine", () => {
  it("is asked about each thing by its name", async () => {
    saying({ allow: true });
    const { authorization } = engine({ secret: "shared-by-both" });
    wire.answer = () => ({ status: 500 });
    await authorization.hasCapability(ADA, "graphical.target.read");
    await authorization.isAdmin(ADA);
    await authorization.canCreateSession(ADA);
    await authorization.isOwner(ADA, SESSION);
    await authorization.canReadSession(ADA, SESSION);
    await authorization.canReadRecording(ADA, SESSION);
    await authorization.canMutateSession(ADA, SESSION, "session.control.mode");
    await authorization.canReadProfile(ADA, PROFILE);
    await authorization.canMutateProfile(ADA, PROFILE);
    await authorization.browserRole(ADA, SESSION);
    const principal = {
      subject_id: "ada",
      tenant_id: null,
      roles: ["viewer"],
      scopes: ["session.read"],
      claims: { team: "a" },
    };
    const [session, profile] = [{ session_id: "s1" }, { profile_id: "p1" }];
    expect(wire.arrived.map(({ body }) => JSON.parse(body))).toEqual([
      { principal, action: "graphical.target.read", context: {} },
      { principal, action: "admin", context: {} },
      { principal, action: "session.control.create", context: {} },
      { principal, action: "session.owner", context: session },
      { principal, action: "session.read", context: session },
      { principal, action: "session.recording.read", context: session },
      { principal, action: "session.control.mode", context: session },
      { principal, action: "profile.read", context: profile },
      { principal, action: "profile.mutate", context: profile },
      {
        principal: { subject_id: "ada", tenant_id: null, roles: ["viewer"] },
        session_id: "s1",
        action: "resolve_role",
      },
    ]);
    const { body, headers } = wire.arrived[0] as Arrived;
    const signed = [headers["x-uterm-signature"], headers["x-uterm-timestamp"]] as [string, string];
    expect(verifyWebhookSignature("shared-by-both", Buffer.from(body), ...signed, { now: NOW })).toBe(true);
  });

  it("is shown no claims where there are none", async () => {
    const { claims: _none, ...caller } = ADA;
    await engine().authorization.isAdmin(caller);
    expect(JSON.parse(wire.arrived[0]?.body as string).principal.claims).toEqual({});
  });

  it.each(ALLOWS)("allows with the word true alone: $name", async ({ body, allowed }) => {
    wire.answer = () => ({ body });
    expect(await engine().authorization.isAdmin(ADA)).toBe(allowed);
  });

  it.each(LIMITS)("may answer $padded_to bytes: $taken", async ({ body, padded_to, taken }) => {
    wire.answer = () => ({ body: body.padEnd(padded_to) });
    expect(await engine().authorization.canCreateSession(ADA)).toBe(taken);
  });

  it.each(ROLES.cases)("says what a browser is: $name", async ({ body, status, headers, secret, role }) => {
    wire.answer = () => ({ body, status, headers });
    const { authorization } = engine({ secret, now: () => ROLES.now });
    expect(await authorization.browserRole(ADA, SESSION)).toBe(role);
  });

  it("allows nothing when it does not answer, and the log says why", async () => {
    const refused = [
      [() => ({ status: 503, body: '{"allow": true}' }), {}, "HTTP 503"],
      [() => ({ status: 201, body: '{"allow": true}' }), {}, "HTTP 201"],
      [() => ({ body: '{"allow": true}' }), { secret: "s" }, "the answer is not signed with the shared secret"],
      [() => ({ body: "[true]" }), {}, "the answer is not a JSON object"],
      [() => ({ body: "null" }), {}, "the answer is not a JSON object"],
      [() => ({ body: "\ud800" }), {}, "the answer is not a JSON object"],
      [() => ({ body: '{"allow": true}' }), { resolve: async () => [] }, expect.stringContaining("resolved")],
    ] as const;
    for (const [answer, more, error] of refused) {
      clearEgressCache();
      wire.answer = answer;
      const { authorization, log } = engine(more);
      expect(await authorization.isAdmin(ADA)).toBe(false);
      expect(log.events("webhook_authz_failed")).toEqual([{ action: "admin", error: "Error" }]);
      expect(log.events("webhook_authz_failed")[0]?.error).not.toEqual(error);
      expect(JSON.stringify(log.lines)).not.toContain("hunter2");
    }
  });
});

describe("the server's own rules", () => {
  it("are those of a profile's owner, and let everybody read a shared one", async () => {
    const may = async (caller: Caller, visibility: string) => [
      await LOCAL_AUTHORIZATION.canReadProfile(caller, { ...PROFILE, visibility }),
      await LOCAL_AUTHORIZATION.canMutateProfile(caller, { ...PROFILE, visibility }),
    ];
    expect(await may(ADA, "private")).toEqual([true, true]);
    expect(await may(known("bob", ["operator"]), "private")).toEqual([false, false]);
    expect(await may(known("bob", ["operator"]), "shared")).toEqual([true, false]);
    expect(await may(known("root", ["admin"]), "private")).toEqual([true, true]);
    expect(await may(known("guest", ["admin"], "s1"), "private")).toEqual([false, false]);
  });

  it("let nobody read the recording of a session that they may not read", async () => {
    const may = (caller: Caller, visibility: string) =>
      LOCAL_AUTHORIZATION.canReadRecording(caller, { ...SESSION, visibility });
    const [ada, bob] = [known("ada", ["viewer"]), known("bob", ["viewer"])];
    expect([await may(bob, "public"), await may(bob, "private"), await may(ada, "private")]).toEqual([
      true,
      false,
      true,
    ]);
    // Hers may be read, but her token is for no recordings.
    expect(await may(ADA, "public")).toBe(false);
  });

  it("know what a role may do", async () => {
    expect(await LOCAL_AUTHORIZATION.hasCapability(ADA, "session.read")).toBe(true);
    expect(await LOCAL_AUTHORIZATION.hasCapability(ADA, "graphical.target.manage")).toBe(false);
  });

  it("are asked by nobody but the provider, or the policy engine would not be", () => {
    const [provider, ...rules] = ["authorization-provider.ts", "authorization.ts", "index.ts"];
    const sources = readdirSync(import.meta.dirname, { recursive: true, encoding: "utf8" }).filter(
      (name) => name.endsWith(".ts") && !name.endsWith(".test.ts") && ![provider, ...rules].includes(name),
    );
    const asking = sources.filter((name) =>
      /import \{[^}]*\b(is(Admin|Owner)|can[A-Z]\w+|hasCapability|browserRoleFor)\b[^}]*\} from "[./]+authorization\.ts"/.test(
        readFileSync(join(import.meta.dirname, name), "utf8"),
      ),
    );
    expect(sources.length).toBeGreaterThan(50);
    expect(asking).toEqual([]);
  });
});

describe("a server with a policy engine", () => {
  const SERVED = { governance: { authz_webhook_url: "https://authz.example/may", authz_webhook_timeout_s: 0.2 } };
  const served = () =>
    serve([{ session_id: "s1", owner: "ada", visibility: "public", connector_type: "shell" }], SERVED, {
      outbound: OUTBOUND,
    });
  const browser = async (server: ReturnType<typeof serve>, headers = VIEWER) => {
    const upgrade = new Request("http://127.0.0.1/ws/browser/s1/term", { headers });
    return new FakeSocket().serve((await server.app.upgrade(upgrade)) as SocketHandler);
  };

  it.each([
    ["GET", "/api/sessions/s1", undefined],
    ["PATCH", "/api/sessions/s1", { display_name: "x" }],
    ["DELETE", "/api/sessions/s1", undefined],
    ["DELETE", "/api/sessions", { filter: {} }],
    ["POST", "/api/sessions", { session_id: "s2" }],
    ["GET", "/api/sessions/s1/recording", undefined],
    ["GET", "/api/approvals", undefined],
    ["GET", "/api/keys", undefined],
    ["POST", "/worker/s1/hijack/acquire", {}],
    ["GET", "/worker/s1/hijack/00000000-0000-4000-8000-000000000000/snapshot", undefined],
    ["POST", "/worker/s1/input_mode", { input_mode: "open" }],
    ["POST", "/worker/s1/disconnect_worker", undefined],
  ])("takes no token's word for it: %s %s", async (method, path, body) => {
    saying({ allow: false });
    expect((await ask(served(), method, path, body, ADMIN)).status).toBe(403);
    expect(wire.arrived).toHaveLength(1);
  });

  it("lists what the engine lets a caller read", async () => {
    wire.answer = ({ body }) => ({
      body: JSON.stringify({ allow: JSON.parse(body).context.session_id === "s1" }),
    });
    const server = serve([{ session_id: "s0" }, { session_id: "s1" }], SERVED, { outbound: OUTBOUND });
    const { body } = await ask(server, "GET", "/api/sessions", undefined, VIEWER);
    expect(body.map((one: { session_id: string }) => one.session_id)).toEqual(["s1"]);
  });

  it("does not let the engine give back what was taken away", async () => {
    saying({ allow: true });
    const server = served();
    const shared = bearer("share:s1:one", ["viewer"]);
    expect((await ask(server, "GET", "/api/sessions/s1", undefined, shared)).status).toBe(200);
    expect((await ask(server, "POST", "/api/sessions/s1/viewers/revoke")).status).toBe(200);
    expect((await ask(server, "GET", "/api/sessions/s1", undefined, shared)).status).toBe(403);
    expect((await ask(server, "GET", "/api/sessions/s1/recording", undefined, shared)).status).toBe(403);
  });

  it("lets a browser in as what the engine says", async () => {
    saying({ allow: true, role: "operator" });
    const socket = await browser(served());
    await expect.poll(() => socket.of("hello"), { timeout: 4000 }).toMatchObject([{ role: "operator" }]);
    await socket.leave();
  });

  it("sends a browser away when it takes too long to find out", async () => {
    const server = serve([{ session_id: "s1" }]);
    const asked: string[] = [];
    Object.assign(server.hub, {
      authorization: {
        ...LOCAL_AUTHORIZATION,
        canReadSession: () => {
          asked.push("read");
          return new Promise(() => {});
        },
      },
    });
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const answered = vi.fn();
      const answer = converse(server, "/ws/browser/s1/term");
      void answer.then(answered);
      await settled();
      await vi.advanceTimersByTimeAsync(4999);
      expect([asked, answered.mock.calls]).toEqual([["read"], []]);
      await vi.advanceTimersByTimeAsync(1);
      expect(await answer).toBe(503);
      expect(server.metrics.get("browser_role_resolution_timeout")).toBe(1);
    } finally {
      vi.useRealTimers();
    }
  });
});
