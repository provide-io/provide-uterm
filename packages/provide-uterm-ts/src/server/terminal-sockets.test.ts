//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who gets as far as a conversation, and what they may do in it. */

import { describe, expect, it, vi } from "vitest";
import { encodeJwt } from "../serverauth/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { FakeSocket, known, settled } from "../testing/socket-harness.ts";
import { type BootstrappedServer, bootstrapServer } from "./bootstrap.ts";
import { terminalStanding } from "./session-access.ts";
import { resumesInto } from "./terminal-sockets.ts";

const { adhoc_worker: ADHOC, worker_token_refusals: REFUSALS } = loadGolden<{
  adhoc_worker: { role: string; admin_session_scope: string | null; observers: boolean; browser_role: string | null }[];
  worker_token_refusals: { path: string; presented: string; status: number }[];
}>("security_identity_golden.json");

const NOW = 1_700_000_000;
const BROWSER = "/ws/browser/s/term";
const WORKER = "/ws/worker/s/term";

type Document = Record<string, unknown>;

function serve(document: Document = {}, options: { testMode?: boolean } = {}): BootstrappedServer {
  const { auth, ...rest } = document;
  return bootstrapServer({
    document: {
      auth: { ...JWT_AUTH, ...(auth as Document | undefined) },
      sessions: [{ session_id: "s", visibility: "public", input_mode: "hijack", owner: "olga" }],
      ...rest,
    },
    now: () => NOW,
    ...options,
  });
}

function token(subject: string, roles: string[], iat = NOW): string {
  const claims = { sub: subject, roles, iss: "provide-uterm", aud: "provide-uterm-server", iat, exp: NOW + 600 };
  return encodeJwt(claims, JWT_SECRET);
}

const bearer = (value: string) => ({ Authorization: `Bearer ${value}` });

/** Ask for a conversation, and have it when there is one. */
async function ask(server: BootstrappedServer, path: string, headers: Record<string, string>) {
  const opened = await server.app.upgrade(new Request(`http://127.0.0.1${path}`, { headers }));
  if (opened instanceof Response) {
    return { status: opened.status, headers: opened.headers, body: await opened.json(), socket: undefined };
  }
  const socket = new FakeSocket().serve(opened);
  await settled();
  return { status: 101, socket, body: undefined, headers: undefined };
}

describe("an upgrade", () => {
  it("asks which page, then who, and only then for what", async () => {
    const lines = sdkLogs();
    const server = serve();
    const foreign = { Origin: "https://evil.example", Host: "127.0.0.1" };
    const anybody = await ask(server, "/ws/nothing", foreign);
    expect([anybody.status, anybody.body]).toEqual([403, { detail: "origin not allowed" }]);
    expect(lines.filter(({ message }) => message === "websocket_origin_rejected")).toHaveLength(1);
    expect(JSON.stringify(lines)).not.toContain(foreign.Origin);
    const nobody = await ask(server, "/ws/nothing", {});
    expect([nobody.status, nobody.body]).toEqual([401, { detail: "authentication required" }]);
    expect(nobody.headers?.get("WWW-Authenticate")).toBe("Bearer");
    expect(server.metrics.get("auth_failures_ws_total")).toBe(1);
    const known = bearer(token("alice", ["admin"]));
    expect((await ask(server, "/ws/nothing", known)).status).toBe(404);
    expect((await ask(server, "/ws/browser/a%20b/term", known)).status).toBe(422);
    expect((await ask(server, "/ws/worker/a%zz/term", known)).status).toBe(422);
  });

  it("takes a page that is listed", async () => {
    const server = serve({ server: { allowed_origins: ["https://ui.example"] } });
    const headers = { Origin: "https://UI.example/", ...bearer(token("alice", ["admin"])) };
    const { socket } = await ask(server, BROWSER, headers);
    expect(socket?.of("hello")).toHaveLength(1);
    await socket?.leave();
  });

  it("is refused with the headers of every other answer", async () => {
    const { headers } = await ask(serve(), BROWSER, {});
    expect(headers?.get("x-content-type-options")).toBe("nosniff");
  });

  it("takes a token from the cookie a browser can send", async () => {
    const server = serve({ auth: { token_cookie: "session" } });
    const { socket } = await ask(server, BROWSER, { Cookie: `a=b; session="${token("vera", ["viewer"])}"` });
    expect(socket?.of("hello")).toMatchObject([{ role: "viewer" }]);
    await socket?.leave();
    expect((await ask(serve({ auth: { token_cookie: "" } }), BROWSER, { Cookie: "=x" })).status).toBe(401);
  });

  it("is everybody's in test mode", async () => {
    const { socket } = await ask(serve({}, { testMode: true }), "/ws/browser/anything/term", {});
    expect(socket?.of("hello")).toMatchObject([{ role: "admin", worker_id: "anything" }]);
    await socket?.leave();
  });
});

describe("a worker", () => {
  it.each(REFUSALS.filter(({ path }) => path.startsWith("/ws/")))("is refused with $presented", async (row) => {
    // As the header reads on the wire, a byte for each character.
    const presented = Buffer.from(row.presented, "utf-8").toString("latin1");
    expect((await ask(serve(), row.path, bearer(presented))).status).toBe(row.status);
  });

  it("is let in with the workers' token, which opens nothing else", async () => {
    const server = serve();
    const workers = bearer(JWT_AUTH.worker_bearer_token);
    const { socket } = await ask(server, WORKER, workers);
    expect(server.hub.registry.get("s")?.workerWs).toBe(socket);
    await socket?.leave();
    expect((await ask(server, BROWSER, workers)).status).toBe(401);
  });

  it("is not let in with an operator's own token", async () => {
    const { status, body, headers } = await ask(serve(), WORKER, bearer(token("alice", ["admin"])));
    expect([status, body]).toEqual([401, { detail: "authentication required" }]);
    expect(headers?.get("WWW-Authenticate")).toBe("Bearer");
  });

  it.each([
    ["drop", undefined],
    ["reject", 1003],
  ])("may stay after a frame that is none: %s", async (setting, code) => {
    const { socket } = await ask(
      serve({ worker_frame_on_invalid: setting }),
      WORKER,
      bearer(JWT_AUTH.worker_bearer_token),
    );
    await socket?.say({ type: "snapshot", raw_tail: 7 });
    expect(socket?.closed?.code).toBe(code);
    await socket?.leave();
  });
});

describe("a browser", () => {
  it.each([
    ["alice", ["admin"], "admin"],
    ["olga", ["viewer"], "operator"],
    ["oscar", ["operator"], "operator"],
    ["vera", ["viewer"], "viewer"],
  ])("%s with %j is %s", async (subject, roles, role) => {
    const { socket } = await ask(serve(), BROWSER, bearer(token(subject, roles)));
    expect(socket?.of("hello")).toMatchObject([{ role }]);
    await socket?.leave();
  });

  it("is not told whether there is a session it may not see", async () => {
    const server = serve({ sessions: [{ session_id: "s", visibility: "private", owner: "olga" }] });
    const headers = bearer(token("vera", ["viewer"]));
    const hidden = await ask(server, BROWSER, headers);
    const missing = await ask(server, "/ws/browser/none/term", headers);
    expect([hidden.status, hidden.body]).toEqual([403, { detail: "insufficient privileges" }]);
    expect([missing.status, missing.body]).toEqual([hidden.status, hidden.body]);
    expect(server.hub.registry.get("none")).toBeUndefined();
  });

  it.each(ADHOC)("of a worker nobody made a session for: %j", async (row) => {
    const { authorization } = serve().hub;
    const principal = known("somebody", [row.role], row.admin_session_scope ?? undefined);
    const standing = await terminalStanding(authorization, principal, undefined, row.observers);
    expect(standing ?? null).toEqual(row.browser_role && { role: row.browser_role, onlyWatches: false });
  });

  it("may watch a worker without a session where the configuration says so", async () => {
    const server = serve({ auth: { allow_adhoc_browser_observers: true } });
    const { socket } = await ask(server, "/ws/browser/other/term", bearer(token("oscar", ["operator"])));
    expect(socket?.of("hello")).toMatchObject([{ role: "operator" }]);
    await socket?.leave();
  });

  it("is sent away when its access is taken back, and does not get in again", async () => {
    const server = serve();
    const shared = bearer(token("share:s:one", ["viewer"]));
    const [viewer, other] = [
      await ask(server, BROWSER, shared),
      await ask(server, BROWSER, bearer(token("vera", ["viewer"]))),
    ];
    const revoke = await server.app.handle(
      new Request("http://127.0.0.1/api/sessions/s/viewers/revoke", {
        method: "POST",
        headers: bearer(token("alice", ["admin"])),
      }),
    );
    expect(await revoke.json()).toMatchObject({ closed: 1, close_code: 4410 });
    expect(viewer.socket?.closed).toEqual({ code: 4410, reason: "viewer access revoked" });
    expect(other.socket?.closed).toBeUndefined();
    expect((await ask(server, BROWSER, shared)).status).toBe(403);
    await viewer.socket?.leave();
    await other.socket?.leave();
  });

  it("is sent away when its access was taken back while it was let in", async () => {
    const server = serve();
    const opened = await server.app.upgrade(
      new Request(`http://127.0.0.1${BROWSER}`, { headers: bearer(token("share:s:one", ["viewer"])) }),
    );
    const create = server.hub.resume.store.create.bind(server.hub.resume.store);
    vi.spyOn(server.hub.resume.store, "create").mockImplementationOnce(async (...asked) => {
      await server.app.handle(
        new Request("http://127.0.0.1/api/sessions/s/viewers/revoke", {
          method: "POST",
          headers: bearer(token("alice", ["admin"])),
        }),
      );
      return create(...asked);
    });
    const socket = new FakeSocket().serve(opened as Exclude<typeof opened, Response>);
    await settled();
    expect(socket.closed).toEqual({ code: 4410, reason: "viewer access revoked" });
    await socket.leave();
  });
});

describe("a resume token", () => {
  const { registry } = serve();
  const kept = { token: "t", workerId: "s", role: "viewer" as const, expiresAt: 0, wasHijackOwner: false };

  it("is for the session it was made for, and not for one made since", () => {
    // One of the configuration is there from before the server was started.
    expect(resumesInto(registry, { ...kept, createdAt: NOW - 1 })).toBe(true);
    const session = must(registry.definition("s"), "the session");
    registry.replace({ ...session, display_name: "renamed" });
    expect(resumesInto(registry, { ...kept, createdAt: NOW - 1 })).toBe(true);
    registry.remove("s");
    registry.add(session);
    expect(resumesInto(registry, { ...kept, createdAt: NOW + 1 })).toBe(true);
    expect(resumesInto(registry, { ...kept, createdAt: NOW })).toBe(true);
    expect(resumesInto(registry, { ...kept, createdAt: NOW - 1 })).toBe(false);
    expect(resumesInto(registry, { ...kept, workerId: "gone", createdAt: NOW + 1 })).toBe(false);
  });

  it("is asked about by a server that is running", () => {
    const { hub } = serve();
    expect(hub.mayResume({ ...kept, createdAt: NOW + 1 })).toBe(true);
    expect(hub.mayResume({ ...kept, workerId: "gone", createdAt: NOW + 1 })).toBe(false);
  });
});
