//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who may attach a console to a session, look at it and act on it, and when it is let go of. */

import { once } from "node:events";
import { describe, expect, it, vi } from "vitest";
import { listeningConsole, takenOver } from "../testing/console.ts";
import { ask, bearer, NOW, serve, VIEWER } from "../testing/served.ts";
import type { BootstrappedServer } from "./bootstrap.ts";

const ROOT = bearer("root", ["admin"], "acme");
const ATTACH = "/worker/s1/gui/attach";
const SESSION = { session_id: "s1", input_mode: "hijack", visibility: "public" };
const ATTACHED = { status: 200, body: { ok: true, target_id: "console" } };

function build(endpoint?: string, document: Record<string, unknown> = {}): BootstrappedServer {
  const target = { target_id: "console", tenant_id: "acme", width: 8, height: 4 };
  const where = endpoint === undefined ? { protocol: "memory" } : { protocol: "rfb", target_address: endpoint };
  return serve([SESSION], { graphical_targets: [{ ...target, ...where }], ...document });
}

const attach = (server: BootstrappedServer, headers = ROOT) =>
  ask(server, "POST", ATTACH, { target_id: "console" }, headers);

describe("a console", () => {
  it("is looked at and acted on through the lease of its session", async () => {
    const server = build();
    const lease = await takenOver(server, ROOT);
    expect(await ask(server, "GET", `${lease}/gui/screenshot`, undefined, ROOT)).toEqual({
      status: 404,
      body: { error: "No graphical session attached." },
    });
    expect(await attach(server)).toEqual(ATTACHED);
    const blank = await ask(server, "GET", `${lease}/gui/screenshot`, undefined, ROOT);
    expect(blank).toMatchObject({ status: 200, body: { ok: true, worker_id: "s1" } });
    expect(blank.body.lease_expires_at).toBeGreaterThan(NOW);
    for (const [verb, body] of [
      ["click", { x: 1, y: 1 }],
      ["type", { text: "a" }],
      ["key", { key_name: "Enter" }],
      ["drag", { start_x: 2, end_x: 3 }],
    ] as const) {
      expect(await ask(server, "POST", `${lease}/gui/${verb}`, body, ROOT)).toEqual({
        status: 200,
        body: { ok: true },
      });
    }
    const drawn = await ask(server, "GET", `${lease}/gui/screenshot`, undefined, ROOT);
    expect(drawn.body.screenshot).not.toBe(blank.body.screenshot);
  });

  it("is nobody's who holds no lease of their own", async () => {
    const server = build();
    const lease = await takenOver(server, ROOT);
    await attach(server);
    const other = bearer("rita", ["admin"], "acme");
    expect(await ask(server, "GET", `${lease}/gui/screenshot`, undefined, other)).toEqual({
      status: 403,
      body: { error: "hijack lease not owned by caller" },
    });
    expect(await ask(server, "POST", "/worker/s1/hijack/abc/gui/click", {}, ROOT)).toEqual({
      status: 404,
      body: { error: "Invalid or expired hijack session." },
    });
  });

  it("is anybody's who may read the session, on a lease that says of nobody whose it is", async () => {
    const server = build();
    server.hub.registerWorker("s1", { sendText: async () => undefined }, "hijack");
    const lease = { owner: "o", leaseSeconds: 60, hijackId: "abc", now: server.hub.monotonic() };
    await server.hub.lease.tryAcquireRest("s1", lease);
    await attach(server);
    const seen = await ask(server, "GET", "/worker/s1/hijack/abc/gui/screenshot", undefined, VIEWER);
    expect(seen.status).toBe(200);
  });

  it("is reached as the session is: looked at by who may read, the rest by who may take over", async () => {
    const server = build();
    const read = "/worker/s1/hijack/abc/gui/screenshot";
    const change = "/worker/s1/hijack/abc/gui/click";
    const lapsed = [404, "Invalid or expired hijack session."];
    for (const [method, path, headers, answer] of [
      ["GET", read, VIEWER, lapsed],
      ["POST", change, VIEWER, [403, "insufficient privileges"]],
      ["POST", change, ROOT, lapsed],
      ["POST", ATTACH, bearer("olga", ["operator"], "acme"), [403, "insufficient privileges"]],
      ["GET", read.replace("s1", "ghost"), ROOT, [404, "unknown session: ghost"]],
      ["POST", ATTACH.replace("s1", "a%20b"), ROOT, [422, "invalid route path parameters"]],
      ["GET", read.replace("abc", "XYZ"), ROOT, [422, "invalid route path parameters"]],
    ] as const) {
      const { status, body } = await ask(server, method, path, method === "GET" ? undefined : "{", headers);
      expect([status, body.detail ?? body.error], `${method} ${path}`).toEqual(answer);
    }
  });

  it("is attached by who may use one, by the scopes of their token", async () => {
    // Whoever may take the session over and not attach a console.
    const server = build();
    const scoped = bearer("root", ["admin"], "acme", "session.control.hijack");
    expect(await attach(server, scoped)).toEqual({ status: 403, body: { error: "insufficient privileges" } });
  });

  it("is not on a private address when the configuration forbids that", async () => {
    const { endpoint, sockets } = await listeningConsole();
    const server = build(endpoint, { security: { block_private_connector_targets: true } });
    expect((await attach(server)).status).toBe(403);
    expect(sockets).toHaveLength(0);
  });
});

describe("the connection to a console", () => {
  it("ends with the session, with the server, and with another console in its place", async () => {
    const { endpoint, sockets } = await listeningConsole();
    const server = build(endpoint);
    const stop = await server.app.start();
    const attached = async () => {
      expect(await attach(server)).toEqual(ATTACHED);
      return once(sockets.at(-1) as (typeof sockets)[0], "close");
    };
    const replaced = attached();
    await vi.waitFor(() => expect(sockets).toHaveLength(1));
    // Asked for while the first is still being greeted, it comes after it.
    const taken = attached();
    await replaced;
    await vi.waitFor(() => expect(sockets).toHaveLength(2));

    expect((await ask(server, "DELETE", "/api/sessions/s1", undefined, ROOT)).status).toBe(200);
    await taken;

    expect((await ask(server, "POST", "/api/sessions", { ...SESSION, auto_start: false }, ROOT)).status).toBe(200);
    expect(await attach(server)).toEqual(ATTACHED);
    const stopped = once(sockets.at(-1) as (typeof sockets)[0], "close");
    await stop();
    await stopped;
  });

  it("is not kept for a session that went while it was made", async () => {
    // It says nothing until it is told to, so that there is a while.
    const { endpoint, sockets } = await listeningConsole(Buffer.alloc(0));
    const server = build(endpoint);
    const attaching = attach(server);
    await vi.waitFor(() => expect(sockets).toHaveLength(1));
    const [socket] = sockets as [(typeof sockets)[0]];
    await ask(server, "DELETE", "/api/sessions/s1", undefined, ROOT);
    const ended = once(socket, "close");
    const { RFB_GREETING } = await import("../testing/console.ts");
    socket.write(RFB_GREETING);
    expect(await attaching).toEqual({ status: 404, body: { detail: "unknown session: s1" } });
    await ended;
  });
});
