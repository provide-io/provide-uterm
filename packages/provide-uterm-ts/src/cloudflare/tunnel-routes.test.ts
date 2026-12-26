//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { as, Edge } from "../testing/cf-edge.ts";
import { type Asked, ORIGIN, stubWorkerd } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { hashToken } from "../tunnel/token-hash.ts";
import { seal, unseal } from "./invitations.ts";

type Row = Record<string, unknown>;

const golden = loadGolden<{
  cloudflare_tunnel: Array<{ name: string; body: string; status: number; error: string | null; tags: unknown }>;
  tunnel_ttl: Array<{ name: string; body: string; status: number; detail: string | null; lifetime_s: number | null }>;
}>("security_requests_golden.json");

const NOW_S = 1_800_000_000;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["Date"], now: NOW_S * 1000 });
  await stubWorkerd();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const create = async (edge: Edge, body: unknown, more: Asked = {}): Promise<[number, Row]> =>
  (await edge.told("/api/tunnels", { method: "POST", body, ...(await as("operator")), ...more })) as [number, Row];

/** Ask for a change of a tunnel's tokens. */
const change = async (edge: Edge, how: "revoke" | "rotate", tunnelId: unknown, role = "operator", more: Asked = {}) =>
  (await edge.told(`/api/tunnels/${tunnelId}/tokens${how === "rotate" ? "/rotate" : ""}`, {
    method: how === "rotate" ? "POST" : "DELETE",
    ...(await as(role)),
    ...more,
  })) as [number, Row];

/** The invitation in a link. */
const invited = (url: unknown): string => new URL(String(url)).searchParams.get("invite") as string;

describe("a tunnel that is made", () => {
  it("is its maker's, and is said how to be reached", async () => {
    const edge = new Edge();
    const headers = { "CF-Connecting-IP": "192.0.2.7" };
    const [status, made] = await create(edge, { display_name: "build", tags: ["ops"] }, { headers });
    const id = made.tunnel_id;
    expect(status).toBe(200);
    expect(id).toMatch(/^tunnel-[0-9a-f]{12}$/);
    expect(made).toEqual({
      tunnel_id: id,
      display_name: "build",
      tunnel_type: "terminal",
      ws_endpoint: `/tunnel/${id}`,
      worker_token: expect.stringMatching(/^[\w-]{43}$/),
      share_url: expect.stringMatching(new RegExp(`^${ORIGIN}/s/${id}\\?invite=[\\w-]{43}$`)),
      control_url: expect.stringMatching(new RegExp(`^${ORIGIN}/s/${id}\\?invite=[\\w-]{43}$`)),
      expires_at: NOW_S + 3600,
    });

    const entry = edge.kv.session(String(id)) as Row;
    // The registry lets nobody in: it has the tokens of the guests as only their invitations open them.
    const share = unseal(entry.share_invite_token, invited(made.share_url));
    const control = unseal(entry.control_invite_token, invited(made.control_url));
    expect([share, control]).toEqual([expect.stringMatching(/^[\w-]{43}$/), expect.stringMatching(/^[\w-]{43}$/)]);
    expect(entry).toEqual({
      session_id: id,
      display_name: "build",
      created_at: NOW_S,
      expires_at: NOW_S + 3600,
      connector_type: "tunnel:terminal",
      lifecycle_state: "waiting",
      input_mode: "open",
      connected: false,
      auto_start: false,
      tags: ["ops"],
      recording_enabled: true,
      recording_available: false,
      owner: "operator-1",
      tenant_id: null,
      visibility: "private",
      last_error: null,
      hijacked: false,
      tunnel_type: "terminal",
      worker_token_hash: hashToken(String(made.worker_token)),
      share_token_hash: hashToken(String(share)),
      control_token_hash: hashToken(String(control)),
      issued_ip: "192.0.2.7",
      share_page: "session",
      share_invite_hash: hashToken(invited(made.share_url)),
      share_invite_token: seal(String(share), invited(made.share_url)),
      share_invite_expires_at: NOW_S + 300,
      control_invite_hash: hashToken(invited(made.control_url)),
      control_invite_token: seal(String(control), invited(made.control_url)),
      control_invite_expires_at: NOW_S + 300,
    });
    // Five secrets, and no two the same.
    const secrets = [made.worker_token, share, control, invited(made.share_url), invited(made.control_url)];
    expect(new Set(secrets).size).toBe(5);
    expect(edge.asked).toEqual([]);
  });

  it("is called by its id unless it is given a name, and shows an inspector for what is not a terminal", async () => {
    const edge = new Edge();
    const [, made] = await create(edge, { tunnel_type: "http", display_name: "" });
    expect(made).toMatchObject({ display_name: made.tunnel_id, tunnel_type: "http" });
    expect(edge.kv.session(String(made.tunnel_id))).toMatchObject({
      display_name: made.tunnel_id,
      connector_type: "tunnel:http",
      tunnel_type: "http",
      share_page: "inspect",
      issued_ip: "",
    });
  });

  it("is only for somebody who is signed in, and needs a registry", async () => {
    const edge = new Edge();
    expect((await edge.ask("/api/tunnels", { method: "POST", body: {} })).status).toBe(401);
    expect(edge.kv.entries.size).toBe(0);
    expect(await create(new Edge({ SESSION_REGISTRY: undefined }), {})).toEqual([
      500,
      { error: "SESSION_REGISTRY not configured" },
    ]);
  });

  it.each(["tunnel_type", "display_name"])("has a %s that is text", async (field) => {
    const edge = new Edge();
    expect(await create(edge, { [field]: 5 })).toEqual([422, { error: `${field} must be a string` }]);
    expect(edge.kv.entries.size).toBe(0);
  });

  it.each(golden.cloudflare_tunnel)("is what the reference makes of a body with $name", async (row) => {
    const edge = new Edge();
    const [status, made] = await create(edge, row.body);
    // What is not JSON was to say something. The corpus still takes it for an empty body.
    const broken = row.name === "not JSON" && { status: 422, error: "request body must be a JSON object", tags: null };
    const expected = { ...row, ...broken };
    expect(status).toBe(expected.status);
    expect(made.error ?? null).toBe(expected.error);
    expect(edge.kv.session(String(made.tunnel_id))?.tags ?? null).toEqual(expected.tags);
  });

  it.each(golden.tunnel_ttl)("lasts as long as in the reference for $name", async (row) => {
    const edge = new Edge();
    const [status, made] = await create(edge, row.body);
    expect(status).toBe(row.status);
    expect(made.error ?? null).toBe(row.detail);
    expect(status === 200 ? Number(made.expires_at) - NOW_S : null).toBe(row.lifetime_s);
  });

  it("lasts as long as the deployment says, and at least a minute", async () => {
    const edge = new Edge({ TUNNEL_TOKEN_TTL_S: "120" });
    expect((await create(edge, {}))[1].expires_at).toBe(NOW_S + 120);
    expect((await create(edge, { ttl_s: 0 }))[1].expires_at).toBe(NOW_S + 60);
    // Somebody may ask for up to 24 times of it, whatever that is.
    expect((await create(edge, { ttl_s: 2880 }))[1].expires_at).toBe(NOW_S + 2880);
    expect((await create(edge, { ttl_s: 2881 }))[1].expires_at).toBe(NOW_S + 2880);
    const lasting = new Edge({ TUNNEL_TOKEN_TTL_S: "172800" });
    expect((await create(lasting, {}))[1].expires_at).toBe(NOW_S + 172_800);
  });
});

describe("a tunnel's tokens", () => {
  const made = async (edge: Edge, body: unknown = {}) => String((await create(edge, body))[1].tunnel_id);

  it("are nobody's once they are revoked, nor are the invitations", async () => {
    const edge = new Edge();
    const id = await made(edge);
    const before = edge.kv.session(id) as Row;
    expect(await change(edge, "revoke", id)).toEqual([200, { ok: true, session_id: id }]);
    const kept = Object.entries(before).filter(([field]) => !field.includes("_invite_"));
    expect(edge.kv.session(id)).toEqual({
      ...Object.fromEntries(kept),
      worker_token_hash: null,
      share_token_hash: null,
      control_token_hash: null,
      revoked: true,
      credentials_at: NOW_S,
    });
  });

  it("are others once they are rotated, also after they were revoked", async () => {
    const edge = new Edge({ TUNNEL_TOKEN_TTL_S: "600" });
    const id = await made(edge, { tunnel_type: "http", ttl_s: 60 });
    const before = edge.kv.session(id) as Row;
    await change(edge, "revoke", id);
    const [status, rotated] = await change(edge, "rotate", id, "operator", {
      headers: { "CF-Connecting-IP": "192.0.2.8" },
    });
    expect(status).toBe(200);
    expect(Object.keys(rotated).sort()).toEqual([
      "control_url",
      "expires_at",
      "share_url",
      "tunnel_id",
      "worker_token",
      "ws_endpoint",
    ]);
    expect(rotated.expires_at).toBe(NOW_S + 600);
    const after = edge.kv.session(id) as Row;
    expect(Object.keys(after).sort()).toEqual([...Object.keys(before), "credentials_at"].sort());
    expect(after).toMatchObject({
      worker_token_hash: hashToken(String(rotated.worker_token)),
      share_invite_hash: hashToken(invited(rotated.share_url)),
      control_invite_hash: hashToken(invited(rotated.control_url)),
      expires_at: NOW_S + 600,
      issued_ip: "192.0.2.8",
      share_page: "inspect",
      display_name: before.display_name,
    });
    for (const field of ["worker_token_hash", "share_token_hash", "control_token_hash", "share_invite_hash"]) {
      expect(after[field]).not.toBe(before[field]);
    }
  });

  describe.each(["revoke", "rotate"] as const)("to %s", (how) => {
    it("is told to the session's object first", async () => {
      const edge = new Edge();
      const warn = vi.spyOn(console, "warn").mockReturnValue();
      const id = await made(edge);
      const before = edge.kv.entries.get(`session:${id}`);
      edge.answer = async (request) => {
        expect(edge.kv.entries.get(`session:${id}`)).toBe(before);
        expect([request.method, new URL(request.url).pathname, await request.json()]).toEqual([
          "POST",
          `/_internal/tunnel-invite/${id}/credentials`,
          { credentials_at: NOW_S },
        ]);
        expect(request.headers.get("X-Provide-Uterm-Internal")).toBe("worker-invite-redemption-v1");
        expect(request.headers.get("Authorization")).toBeNull();
        return Response.json({ ok: true });
      };
      expect((await change(edge, how, id))[0]).toBe(200);
      expect(edge.asked.map(({ name }) => name)).toEqual([id]);
      expect(edge.kv.session(id)).toMatchObject({ credentials_at: NOW_S });
      expect(warn).not.toHaveBeenCalled();
    });

    it.each([
      ["refuses", { answer: async () => new Response("no", { status: 500 }) }, {}],
      ["cannot be reached", { answer: () => Promise.reject(new Error("gone")) }, {}],
      ["is not bound", {}, { SESSION_RUNTIME: undefined }],
    ])("is done although the object %s, which is said", async (_name, objects, settings) => {
      const edge = Object.assign(new Edge(settings), objects);
      const warn = vi.spyOn(console, "warn").mockReturnValue();
      const id = await made(edge);
      expect((await change(edge, how, id))[0]).toBe(200);
      expect(edge.kv.session(id)).toMatchObject({ credentials_at: NOW_S });
      expect(warn.mock.calls).toEqual([
        [`session not told of its other tokens, old ones may work for a minute tunnel=${id}`],
      ]);
    });

    it("is for the owner and an admin", async () => {
      const edge = new Edge();
      const id = await made(edge);
      const before = edge.kv.entries.get(`session:${id}`);
      expect(await change(edge, how, id, "viewer")).toEqual([403, { error: "forbidden" }]);
      expect(edge.kv.entries.get(`session:${id}`)).toBe(before);
      expect((await change(edge, how, id, "admin"))[0]).toBe(200);
      expect(edge.kv.entries.get(`session:${id}`)).not.toBe(before);
    });

    it("takes a tunnel", async () => {
      const edge = new Edge();
      expect(await change(edge, how, "tunnel-1", "admin")).toEqual([404, { error: "not found" }]);
      const session = JSON.stringify({ session_id: "s1", owner: "operator-1", visibility: "private" });
      edge.kv.entries.set("session:s1", session);
      expect(await change(edge, how, "s1")).toEqual([404, { error: "not found" }]);
      expect(edge.kv.entries.get("session:s1")).toBe(session);
    });

    it("says when the registry has nothing to go by", async () => {
      const edge = new Edge();
      edge.kv.entries.set("session:tunnel-1", "[]");
      expect(await change(edge, how, "tunnel-1", "admin")).toEqual([500, { error: "corrupt entry" }]);
      edge.kv.broken = true;
      expect(await change(edge, how, "tunnel-1", "admin")).toEqual([503, { error: "registry_unavailable" }]);
      expect(await change(new Edge({ SESSION_REGISTRY: undefined }), how, "tunnel-1", "admin")).toEqual([
        500,
        { error: "SESSION_REGISTRY not configured" },
      ]);
    });
  });
});
