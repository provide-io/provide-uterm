//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { setConsentLevel, setSamplingPolicy } from "@provide-io/telemetry";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hashToken } from "../serverauth/token-hash.ts";
import { as, Edge } from "../testing/cf-edge.ts";
import { type Asked, Deployment, ORIGIN, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { readText } from "./body.ts";
import * as entry from "./entry.ts";
import { MAX_BODY_BYTES, SessionRuntime } from "./index.ts";

const BULK = loadGolden<{
  sessions: { session_id: string; state: string }[];
  cases: { name: string; body: string; status: number; detail: string | null; deleted: number; left: string[] }[];
}>("bulkdelete_golden.json");

beforeEach(stubWorkerd);
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the module that is deployed", () => {
  it("exports the handler and the class of the objects, and nothing else", () => {
    // workerd takes whatever else there is for something it is to serve.
    expect(Object.keys(entry).sort()).toEqual(["SessionRuntime", "default"]);
    expect(entry.SessionRuntime).toBe(SessionRuntime);
    expect(Object.keys(entry.default)).toEqual(["fetch"]);
  });
});

describe("every answer", () => {
  it("has the headers that a browser keeps to", async () => {
    const response = await new Edge().ask("/api/health");
    expect(await response.json()).toEqual({
      ok: true,
      service: "provide-uterm-cloudflare",
      environment: "development",
    });
    expect(response.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(response.headers.get("Content-Security-Policy")).toContain("default-src");
    expect((await new Edge().ask("/nowhere")).headers.get("X-Content-Type-Options")).toBe("nosniff");
  });

  it("is a refusal on settings that are not safe, which are not told to the caller", async () => {
    const log = sdkLogs();
    const edge = new Edge({ WORKER_BEARER_TOKEN: "change-me" });
    expect(await edge.told("/api/health")).toEqual([500, { error: "misconfigured" }]);
    expect(log).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "ERROR", message: "worker_misconfigured", error: "Error" },
    ]);
    expect(JSON.stringify(log)).not.toMatch(/WORKER_BEARER_TOKEN|change-me/);
  });

  it("does not say what went wrong inside", async () => {
    const log = sdkLogs();
    const edge = new Edge();
    edge.answer = async () => {
      throw Object.assign(new Error("the inside https://private.example?key=abc"), { code: "private-code" });
    };
    expect(await edge.told("/worker/s1/hijack/acquire", await as("admin"))).toEqual([500, { error: "internal error" }]);
    expect(log).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "ERROR", message: "worker_request_failed", error: "Error" },
    ]);
    expect(JSON.stringify(log)).not.toMatch(/the inside|private|https:|stack|hijack/);
  });

  it("honors SDK consent and sampling without a parallel Worker sink", async () => {
    const log = sdkLogs();
    const edge = new Edge({ WORKER_BEARER_TOKEN: "change-me" });
    try {
      setConsentLevel("NONE");
      await edge.told("/api/health");
      setConsentLevel("FULL");
      setSamplingPolicy("logs", { defaultRate: 0 });
      await edge.told("/api/health");
      expect(log).toEqual([]);
    } finally {
      setConsentLevel("FULL");
      setSamplingPolicy("logs", { defaultRate: 1 });
    }
  });

  it("is not found where nothing is", async () => {
    const edge = new Edge();
    for (const path of ["/nowhere", "/ws/browser/s1", "/ws/worker/a/b/term", `/tunnel/${"x".repeat(201)}`]) {
      expect(await edge.told(path)).toEqual([404, { error: "not_found", path }]);
    }
    expect(edge.asked).toEqual([]);
  });
});

describe("what the deployment cannot do", () => {
  it("is said to whoever is let in", async () => {
    const edge = new Edge();
    const admin = await as("viewer");
    expect((await edge.ask("/api/lifecycle/capabilities")).status).toBe(401);
    expect((await edge.ask("/api/lifecycle/unheard-of")).status).toBe(401);
    expect(await edge.told("/api/lifecycle/capabilities", admin)).toEqual([
      200,
      {
        browser_quota: {
          supported: false,
          error: "per_principal_browser_quota_unsupported",
          refusal_route: "/api/lifecycle/browser-quota",
        },
        governance: {
          supported: false,
          error: "unsupported_governance",
          refusal_route: "/api/lifecycle/governance",
        },
      },
    ]);
    expect(await edge.told("/api/lifecycle/browser-quota", admin)).toEqual([
      501,
      { error: "per_principal_browser_quota_unsupported", supported: false },
    ]);
    expect(await edge.told("/api/lifecycle/governance", admin)).toEqual([
      501,
      { error: "unsupported_governance", supported: false },
    ]);
    expect((await edge.ask("/api/lifecycle/unheard-of", admin)).status).toBe(404);
  });
});

describe("a route of the shared contract", () => {
  it("is refused before anybody is asked who they are, when it is none", async () => {
    const edge = new Edge();
    const response = await edge.ask("/api/connect", { method: "GET" });
    expect(response.status).toBe(405);
    expect(response.headers.get("Allow")).toBe("POST");
    expect(await response.json()).toEqual({ error: "method not allowed" });
    expect((await edge.ask("/api/sessions", { method: "PUT" })).headers.get("Allow")).toBe("DELETE, GET, POST");
    for (const id of ["a.b", "a%20b", "x%C2%B2", "%E7%AB%AF".repeat(67)]) {
      expect(await edge.told(`/api/sessions/${id}`)).toEqual([422, { error: "invalid route parameter" }]);
    }
    expect(await edge.told("/api/nowhere")).toEqual([404, { error: "not_found", path: "/api/nowhere" }]);
  });

  it("is about a session whose name is in any script", async () => {
    const edge = new Edge();
    const name = "端末-1";
    for (const path of [`/api/sessions/${name}`, `/worker/${name}/hijack/acquire`]) {
      expect((await edge.ask(path, await as("admin"))).status).toBe(200);
    }
    expect(edge.asked.map((asked) => asked.name)).toEqual([name, name]);
  });

  it("asks who is calling, and what they may", async () => {
    const edge = new Edge();
    expect(await edge.told("/api/sessions")).toEqual([401, { error: "authentication required" }]);
    expect((await edge.ask("/api/sessions", { token: "x.y.z" })).status).toBe(401);
    expect((await edge.ask("/api/sessions/s1")).status).toBe(401);
    const rejoin = "/api/pam-events";
    expect(await edge.told(rejoin, { method: "POST", ...(await as("viewer")) })).toEqual([403, { error: "forbidden" }]);
    expect((await edge.ask("/api/sessions", await as("viewer"))).status).toBe(200);
    expect(edge.asked).toEqual([]);
  });

  it("changes nothing for a page of another site", async () => {
    const edge = new Edge();
    const { token } = (await as("admin")) as { token: string };
    const from = (site: string): Asked => ({
      method: "DELETE",
      token,
      headers: { Origin: site },
      body: { filter: {} },
    });
    expect(await edge.told("/api/sessions", from("https://evil.example.test"))).toEqual([
      403,
      { error: "cross_site_blocked" },
    ]);
    expect((await edge.ask("/api/sessions/s1", from("https://evil.example.test"))).status).toBe(403);
    const acquire = { ...from("https://evil.example.test"), method: "POST" };
    expect((await edge.ask("/worker/s1/hijack/acquire", acquire)).status).toBe(403);
    expect(edge.asked).toEqual([]);
    expect((await edge.ask("/api/sessions", from(ORIGIN))).status).toBe(200);
    const read = { token, headers: { Origin: "https://other.example.test" } };
    expect((await edge.ask("/api/sessions", read)).status).toBe(200);
  });

  it("tells the guest of a session how it is and what it shows, and nothing else", async () => {
    const edge = new Edge();
    edge.kv.entries.set(
      "session:s1",
      JSON.stringify({
        visibility: "private",
        share_token_hash: hashToken("look"),
        control_token_hash: hashToken("drive"),
      }),
    );
    const link = (token: string, method = "GET"): Asked => ({
      method,
      headers: { Cookie: `uterm_tunnel_s1=${token}` },
    });
    expect((await edge.ask("/api/sessions/s1", link("made-up"))).status).toBe(401);
    expect((await edge.ask("/api/sessions/s2", link("look"))).status).toBe(401);
    for (const path of ["/api/sessions", "/api/sessions/s1/events", "/api/sessions/s1/webhooks"]) {
      expect((await edge.ask(path, link("drive"))).status).toBe(401);
    }
    for (const method of ["PATCH", "DELETE"]) {
      expect((await edge.ask("/api/sessions/s1", link("drive", method))).status).toBe(401);
    }
    expect(edge.asked).toEqual([]);
    for (const path of ["/api/sessions/s1", "/api/sessions/s1/snapshot"]) {
      expect((await edge.ask(path, link("look"))).status).toBe(200);
      expect((await edge.ask(path, link("drive"))).status).toBe(200);
    }
    expect(edge.asked).toHaveLength(4);
  });

  it("reads the registry only for a guest who shows a cookie of the session", async () => {
    const edge = new Edge();
    const read = vi.spyOn(edge.kv, "get");
    await edge.ask("/api/sessions/s1", await as("admin"));
    await edge.ask("/api/sessions/s1", { headers: { Cookie: "uterm_tunnel_s2=look" } });
    expect(read).not.toHaveBeenCalled();
    await edge.ask("/api/sessions/s1", { headers: { Cookie: "uterm_tunnel_s1=look" } });
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("goes to the object of its session", async () => {
    const edge = new Edge();
    const admin = await as("admin");
    edge.kv.entries.set("session:s1", "{}");
    edge.answer = async () => new Response("no", { status: 403 });
    expect((await edge.ask("/api/sessions/s1", { ...admin, method: "DELETE" })).status).toBe(403);
    expect(edge.kv.entries.size).toBe(1);
    edge.answer = async () => Response.json({ error: "not_found" }, { status: 404 });
    expect((await edge.ask("/api/sessions/s1", admin)).status).toBe(404);
    expect(edge.kv.entries.size).toBe(1);
    // One that was erased before has nothing to be listed for.
    expect((await edge.ask("/api/sessions/s1", { ...admin, method: "DELETE" })).status).toBe(404);
    expect(edge.kv.entries.size).toBe(0);
    // Whoever is a viewer now only watches what is theirs.
    edge.kv.entries.set("session:s1", JSON.stringify({ owner: "ann" }));
    for (const [role, left] of [
      ["viewer", 1],
      ["operator", 0],
    ] as const) {
      await edge.ask("/api/sessions/s1", { method: "DELETE", token: await tokenFor("ann", [role]) });
      expect([role, edge.kv.entries.size]).toEqual([role, left]);
    }
    edge.asked.splice(3);
    edge.kv.entries.set("session:s1", "{}");
    edge.answer = async () => Response.json({ ok: true });
    expect(await edge.told("/api/sessions/s1", admin)).toEqual([200, { ok: true }]);
    expect(edge.kv.entries.size).toBe(1);
    expect(await edge.told("/api/sessions/s1", { ...admin, method: "DELETE" })).toEqual([200, { ok: true }]);
    expect(edge.kv.entries.size).toBe(0);
    expect(edge.asked.map(({ name }) => name)).toEqual(["s1", "s1", "s1", "s1", "s1"]);
  });
});

describe("the sessions there are", () => {
  const session = (session_id: string, visibility: string | undefined, owner: string | null = null) =>
    [`session:${session_id}`, JSON.stringify({ session_id, visibility, owner, worker_token_hash: "digest" })] as const;

  it("are the ones the caller may see, without what opens them", async () => {
    const edge = new Edge();
    for (const [key, value] of [
      session("open", "public"),
      session("old", undefined),
      session("ops", "operator"),
      session("hers", "private", "viewer-1"),
      session("his", "private", "somebody"),
    ]) {
      edge.kv.entries.set(key, value);
    }
    const seen = async (...roles: string[]) => {
      const response = await edge.ask("/api/sessions", await as(...roles));
      expect(response.headers.get("X-Sessions-Scope")).toBe("fleet");
      const text = await response.text();
      expect(text).not.toContain("digest");
      return (JSON.parse(text) as Array<{ session_id: string }>).map(({ session_id }) => session_id);
    };
    expect(await seen("viewer")).toEqual(["open", "hers"]);
    expect(await seen("operator")).toEqual(["open", "ops"]);
    expect(await seen("admin")).toEqual(["open", "old", "ops", "hers", "his"]);
  });

  it("are none without a registry, which is said", async () => {
    const edge = new Edge({ SESSION_REGISTRY: undefined });
    const response = await edge.ask("/api/sessions", await as("admin"));
    expect(response.headers.get("X-Sessions-Scope")).toBe("local");
    expect(await response.json()).toEqual([]);
    const failed = [500, { error: "SESSION_REGISTRY not configured" }];
    const admin = await as("admin");
    expect(await edge.told("/api/sessions", { method: "DELETE", ...admin })).toEqual(failed);
    expect(await edge.told("/api/connect", { method: "POST", body: {}, ...admin })).toEqual(failed);
  });

  it("are not made here", async () => {
    const edge = new Edge();
    const refusal = [501, { error: "session_create_unsupported", supported: false }];
    expect(await edge.told("/api/sessions", { method: "POST", ...(await as("admin")) })).toEqual(refusal);
    expect(edge.kv.entries.size).toBe(0);
  });

  const remove = async (edge: Edge, body: unknown = { filter: {} }, role = "admin") =>
    await edge.told("/api/sessions", { method: "DELETE", body, ...(await as(role)) });

  it("are deleted by an admin, each by its own object, and nothing else is", async () => {
    const edge = new Edge();
    edge.kv.entries.set("session:s1", "{}").set("session:sitzung-ä", "{}").set("profile:p1", "{}");
    expect(await remove(edge, { filter: {} }, "operator")).toEqual([403, { error: "forbidden" }]);
    expect(edge.asked).toEqual([]);
    const answers = [new Response("no", { status: 503 }), Response.json({ error: "not_found" }, { status: 404 })];
    edge.answer = async () => answers.shift() ?? Response.json({ ok: true });
    expect(await remove(edge)).toEqual([200, { ok: false, deleted: 1, failed: ["s1"] }]);
    expect([...edge.kv.entries.keys()]).toEqual(["session:s1", "profile:p1"]);
    expect(await remove(edge)).toEqual([200, { ok: true, deleted: 1 }]);
    expect([...edge.kv.entries.keys()]).toEqual(["profile:p1"]);
    expect(edge.asked.map(({ name }) => name)).toEqual(["s1", "sitzung-ä", "s1"]);
    const { token } = await as("admin");
    for (const { name, request } of edge.asked) {
      expect([request.method, new URL(request.url).pathname]).toEqual([
        "DELETE",
        `/api/sessions/${encodeURIComponent(name)}`,
      ]);
      expect(request.headers.get("Authorization")?.length).toBe(`Bearer ${token}`.length);
      // It has none of the body that chose it.
      expect([request.headers.get("Content-Type"), request.headers.get("Content-Length")]).toEqual([null, null]);
    }
  });

  it("are deleted as far as they can be asked", async () => {
    const log = sdkLogs();
    const edge = new Edge();
    edge.kv.entries.set("session:s1", "{}").set("session:s2", "{}");
    edge.answer = async (request) => {
      if (request.url.endsWith("s1")) {
        throw new Error("it is overloaded");
      }
      return Response.json({ ok: true });
    };
    expect(await remove(edge)).toEqual([200, { ok: false, deleted: 1, failed: ["s1"] }]);
    expect(log).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_session_delete_failed", error: "Error" },
    ]);
    expect(JSON.stringify(log)).not.toContain("overloaded");
  });

  it("are deleted in the state that is asked for", async () => {
    const edge = new Edge();
    for (const [id, entry] of [
      ["on", '{"lifecycle_state": "running"}'],
      ["off", '{"lifecycle_state": "stopped"}'],
      ["no-text", "nonsense"],
      ["no-object", "[]"],
    ]) {
      edge.kv.entries.set(`session:${id}`, entry as string);
    }
    edge.answer = async () => Response.json({ ok: true });
    expect(await remove(edge, { filter: { state: "stopped" } })).toEqual([200, { ok: true, deleted: 1 }]);
    expect(edge.asked.map(({ name }) => name)).toEqual(["off"]);
    expect(await remove(edge, { filter: {} })).toEqual([200, { ok: true, deleted: 3 }]);
    edge.kv.entries.set("session:on", "{}");
    // One that goes while the others are looked at is in no state.
    vi.spyOn(edge.kv, "get").mockResolvedValueOnce(null);
    expect(await remove(edge, { filter: { state: "stopped" } })).toEqual([200, { ok: true, deleted: 0 }]);
    vi.spyOn(edge.kv, "get").mockRejectedValue(new Error("the registry is away"));
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    expect((await remove(edge, { filter: { state: "stopped" } })) as unknown[]).toEqual([
      500,
      { error: "internal error" },
    ]);
  });

  it.each(BULK.cases)("are deleted as the hosted server deletes them, but not by age: $name", async (row) => {
    const edge = new Edge();
    for (const { session_id, state } of BULK.sessions) {
      edge.kv.entries.set(`session:${session_id}`, JSON.stringify({ session_id, lifecycle_state: state }));
    }
    edge.answer = async () => Response.json({ ok: true });
    const everybody = BULK.sessions.map(({ session_id }) => session_id);
    // The registry does not say since when one has been stopped.
    const byAge = row.body.includes('"older_than_s"');
    const [status, said] = byAge ? [422, "sessions can only be filtered by state"] : [row.status, row.detail];
    const asked = { method: "DELETE", ...(row.body !== "" && { body: row.body }), ...(await as("admin")) };
    expect(await edge.told("/api/sessions", asked)).toEqual([
      status,
      status === 200
        ? { ok: true, deleted: row.deleted }
        : {
            error:
              said?.replace(" and older_than_s", "").replace(/stopped$/, "stopped, waiting") ??
              "request body must be a JSON object",
          },
    ]);
    const left = status === 200 ? row.left : everybody;
    expect([...edge.kv.entries.keys()]).toEqual(left.map((id) => `session:${id}`));
    expect(edge.asked.map(({ name }) => name)).toEqual(everybody.filter((id) => !left.includes(id)));
  });

  it("are deleted by an admin by address, who is one with a verified address of the list", async () => {
    const edge = new Edge({ JWT_ADMIN_EMAILS: " Alice@Example.test ,, bob@example.test" });
    const remove = async (claims: Record<string, unknown>) =>
      await edge.told("/api/sessions", {
        method: "DELETE",
        body: { filter: {} },
        token: await tokenFor("a-person", [], claims),
      });
    expect(await remove({ email: "alice@example.test" })).toEqual([200, { ok: true, deleted: 0 }]);
    for (const claims of [
      { email: "carol@example.test" },
      { email: "alice@example.test", email_verified: false },
      { email: "alice@example.test", admin_session_scope: "s1" },
    ]) {
      expect(await remove(claims)).toEqual([403, { error: "forbidden" }]);
    }
  });

  it("are deleted while they wait for a worker, which is a state of the edge alone", async () => {
    const edge = new Edge();
    edge.answer = async () => Response.json({ ok: true });
    for (const state of ["waiting", "stopped"]) {
      edge.kv.entries.set(`session:${state}`, JSON.stringify({ session_id: state, lifecycle_state: state }));
    }
    expect(await remove(edge, { filter: { state: "waiting" } })).toEqual([200, { ok: true, deleted: 1 }]);
    expect([...edge.kv.entries.keys()]).toEqual(["session:stopped"]);
  });

  it("are all kept when more is said than is read", async () => {
    const edge = new Edge();
    edge.kv.entries.set("session:s1", "{}");
    expect(await remove(edge, { filter: { state: "x".repeat(MAX_BODY_BYTES) } })).toEqual([
      413,
      { error: "request body too large" },
    ]);
    expect(edge.asked).toEqual([]);
  });
});

describe("a session that is asked for", () => {
  const connect = async (edge: Edge, body: unknown, role = "operator") =>
    await edge.told("/api/connect", { method: "POST", body, ...(await as(role)) });

  it("keeps a session's own turn settings", async () => {
    const edge = new Edge();
    const options = {
      presence: true,
      auto_transfer_idle_s: 0,
      keystroke_queue: "replay",
      keystroke_replay_confirm: false,
    };
    expect(await connect(edge, options)).toMatchObject([200, options]);
    for (const [key, error] of Object.entries({
      presence: "presence must be a boolean",
      auto_transfer_idle_s: "auto_transfer_idle_s must be a non-negative integer",
      keystroke_queue: "keystroke_queue must be 'display' or 'replay'",
      keystroke_replay_confirm: "keystroke_replay_confirm must be a boolean",
    })) {
      expect(await connect(edge, { [key]: null })).toEqual([422, { error }]);
    }
  });

  it("is its caller's, and private", async () => {
    const edge = new Edge();
    const [status, made] = (await connect(edge, {})) as [number, Record<string, unknown>];
    expect(status).toBe(200);
    const { session_id: id, created_at: createdAt, url, ...rest } = made;
    expect(id).toMatch(/^connect-[0-9a-f]{12}$/);
    expect(createdAt).toBeCloseTo(Date.now() / 1000, -1);
    expect(url).toBe(`/app/session/${id}`);
    expect(rest).toEqual({
      display_name: id,
      connector_type: "shell",
      lifecycle_state: "waiting",
      input_mode: "open",
      connected: false,
      auto_start: false,
      tags: [],
      recording_enabled: true,
      recording_available: false,
      owner: "operator-1",
      tenant_id: null,
      visibility: "private",
      last_error: null,
    });
    const { url: _url, ...entry } = made;
    expect(edge.kv.session(String(id))).toEqual({ ...entry, hijacked: false });
  });

  it("is as it was asked for", async () => {
    const edge = new Edge();
    const body = { connector_type: "ushell", display_name: "one", input_mode: "hijack", tags: ["a"] };
    const [, made] = (await connect(edge, body, "admin")) as [number, Record<string, unknown>];
    expect(made).toMatchObject(body);
    expect(await connect(edge, { input_mode: null })).toMatchObject([200, { input_mode: "open" }]);
    expect(made.session_id).toMatch(/^ushell-/);
    for (const blank of ["", " \n"]) {
      expect(await connect(edge, blank)).toMatchObject([200, { connector_type: "shell" }]);
    }
  });

  it.each([
    [[], "request body must be a JSON object"],
    ["null", "request body must be a JSON object"],
    ["not JSON", "request body must be a JSON object"],
    ['{"tags": NaN}', "request body must be a JSON object"],
    ['{"tags": -Infinity}', "request body must be a JSON object"],
    [{ connector_type: 1 }, "connector_type must be a string"],
    [{ display_name: {} }, "display_name must be a string"],
    [{ input_mode: true }, "input_mode must be a string"],
    [{ input_mode: "" }, "input_mode must be 'hijack' or 'open'"],
    [{ input_mode: "arbitrary" }, "input_mode must be 'hijack' or 'open'"],
    [{ tags: "a" }, "tags must be a list of strings"],
    [{ tags: ["a", 1] }, "tags must be a list of strings"],
  ])("is refused for %j", async (body, message) => {
    const edge = new Edge();
    expect(await connect(edge, body)).toEqual([422, { error: message }]);
    expect(edge.kv.entries.size).toBe(0);
    const [status] = (await connect(edge, { tags: null, display_name: null })) as [number];
    expect(status).toBe(200);
  });

  it("is refused when more is said of it than is read", async () => {
    const edge = new Edge();
    const body = (length: number) =>
      JSON.stringify({ display_name: "x".repeat(length - '{"display_name":""}'.length) });
    expect(((await connect(edge, body(MAX_BODY_BYTES))) as [number])[0]).toBe(200);
    expect(await connect(edge, body(MAX_BODY_BYTES + 1))).toEqual([413, { error: "request body too large" }]);
    // What every server reads.
    expect(MAX_BODY_BYTES).toBe(loadGolden<{ max_body_bytes: number }>("jsonnesting_golden.json").max_body_bytes);
    // Also when nothing is said of its length.
    const stream = new Response("x".repeat(MAX_BODY_BYTES + 1)).body;
    const sent = { method: "POST", body: stream, duplex: "half" } as RequestInit;
    const endless = new Request("https://edge.example.test/", sent);
    expect([endless.headers.get("Content-Length"), await readText(endless)]).toEqual([null, undefined]);
    const nothing = await edge.ask("/api/connect", { method: "POST", ...(await as("operator")) });
    expect(nothing.status).toBe(200);
  });
});

describe("a session's own routes", () => {
  const upgrade = { Upgrade: "websocket" };

  /** The entry of a tunnel. */
  const TUNNEL = {
    visibility: "private",
    worker_token_hash: hashToken("agent"),
    share_token_hash: hashToken("guest"),
    control_token_hash: hashToken("driver"),
    share_invite_hash: hashToken("welcome"),
  };
  const tunnel = (more: Record<string, unknown> = {}, settings: Record<string, unknown> = {}): Edge => {
    const edge = new Edge(settings);
    edge.kv.entries.set("session:s1", JSON.stringify({ ...TUNNEL, ...more }));
    return edge;
  };

  it.each(["/ws/worker/s1/term", "/ws/raw/s1/term", "/tunnel/s1"])(
    "wake no object for a socket without the worker's token or the tunnel's: %s",
    async (path) => {
      const refused = [403, { error: "worker authentication required" }];
      // Also where no such session is, which is not the same as not being able to tell.
      for (const edge of [new Edge(), tunnel(), new Edge({ SESSION_REGISTRY: undefined })]) {
        for (const shown of [{}, { token: "made-up" }, { token: "guest" }, await as("admin")]) {
          expect(await edge.told(path, { headers: upgrade, ...shown })).toEqual(refused);
        }
        expect(edge.asked).toEqual([]);
      }
      const edge = tunnel();
      expect((await edge.ask(path, { headers: upgrade, token: "agent" })).status).toBe(200);
      expect((await edge.ask(path, { headers: upgrade, token: WORKER_TOKEN })).status).toBe(200);
      expect(edge.asked.map(({ name }) => name)).toEqual(["s1", "s1"]);
      expect((await edge.ask(path, { token: "agent" })).status).toBe(401);
    },
  );

  it("leave it to the object while the registry cannot be read", async () => {
    const edge = tunnel();
    edge.kv.broken = true;
    expect((await edge.ask("/tunnel/s1", { headers: upgrade, token: "agent" })).status).toBe(200);
    expect((await edge.ask("/tunnel/s1", { headers: upgrade })).status).toBe(403);
    expect(edge.asked).toHaveLength(1);
  });

  it("wake no object for a stranger", async () => {
    const edge = tunnel();
    const path = "/ws/browser/s1/term";
    expect(await edge.told(path, { headers: upgrade })).toEqual([401, { error: "authentication required" }]);
    expect((await edge.ask(path, { headers: upgrade, token: "x.y.z" })).status).toBe(401);
    expect((await edge.ask(path, { headers: upgrade, token: WORKER_TOKEN })).status).toBe(401);
    const cookie = (token: string, name = "uterm_tunnel_s1") => ({
      headers: { ...upgrade, Cookie: `${name}=${token}` },
    });
    for (const shown of [cookie("made-up"), cookie("agent"), cookie("guest", "uterm_tunnel_s2")]) {
      expect((await edge.ask(path, shown)).status).toBe(401);
    }
    expect((await edge.ask("/worker/s1/hijack/acquire", { method: "POST" })).status).toBe(401);
    expect((await edge.ask("/s/s1?invite=made-up")).status).toBe(404);
    const late = tunnel({ expires_at: Date.now() / 1000 - 1 });
    expect((await late.ask(path, cookie("guest"))).status).toBe(401);
    const nowhere = new Edge();
    expect((await nowhere.ask(path, cookie("made-up"))).status).toBe(401);
    expect((await nowhere.ask("/api/sessions/s1", cookie("made-up"))).status).toBe(401);
    expect([...edge.asked, ...late.asked, ...nowhere.asked]).toEqual([]);

    for (const shown of [cookie("guest"), cookie("driver"), { headers: upgrade, ...(await as("viewer")) }]) {
      expect((await edge.ask(path, shown)).status).toBe(200);
    }
    expect(edge.asked).toHaveLength(3);
  });

  it("are not taken for the Worker's own when somebody outside says so", async () => {
    const edge = new Edge();
    const admin = await as("admin");
    const headers = { "X-Provide-Uterm-Internal": "worker-invite-redemption-v1", "X-Other": "kept" };
    await edge.ask("/worker/s1/hijack/acquire", { method: "POST", body: { lease_s: 5 }, ...admin, headers });
    const [{ request: passed } = {}] = edge.asked;
    expect(passed?.headers.has("X-Provide-Uterm-Internal")).toBe(false);
    expect(passed?.headers.get("X-Other")).toBe("kept");
    expect(passed?.method).toBe("POST");
    expect(await passed?.json()).toEqual({ lease_s: 5 });
  });

  it("need somewhere to be", async () => {
    const edge = new Edge({ SESSION_RUNTIME: undefined });
    expect(await edge.told("/ws/browser/s1/term", { headers: upgrade, ...(await as("admin")) })).toEqual([
      500,
      { error: "SESSION_RUNTIME binding missing" },
    ]);
  });

  it("hand over the socket as it is", async () => {
    const app = new Deployment();
    const edge = new Edge();
    edge.answer = async (asked) => await app.runtime.fetch(asked);
    const response = await edge.ask("/ws/browser/s1/term", { headers: upgrade, ...(await as("admin")) });
    expect(response.status).toBe(101);
    expect(response).toHaveProperty("webSocket", {});
    expect(response.headers.has("X-Content-Type-Options")).toBe(false);
    expect(app.ctx.sockets).toHaveLength(1);
  });
});

describe("the login with ssh through a gateway", () => {
  it.each([
    ["POST", "/api/gateway/key"],
    ["GET", "/api/gateway/sessions"],
    ["GET", "/api/ssh-keys"],
    ["POST", "/api/ssh-keys"],
    ["DELETE", "/api/ssh-keys/SHA256:abc"],
    ["GET", "/app/ssh-keys"],
  ])("is not at the edge, whose %s %s is like a path that there is not", async (method, path) => {
    const edge = new Edge();
    const nowhere = path.startsWith("/app/") ? "/app/no-such-page" : "/api/no-such-thing";
    const body = method === "POST" ? { body: {} } : {};
    for (const who of [{}, await as("admin"), { headers: { Authorization: "UtermGateway x.y.z" } }]) {
      const [status, said] = (await edge.told(path, { method, ...body, ...who })) as [number, object];
      expect([status, said]).toEqual([404, { error: "not_found", path }]);
      expect(await edge.told(nowhere, { method, ...body, ...who })).toEqual([404, { ...said, path: nowhere }]);
    }
    expect(edge.asked).toEqual([]);
  });
});
