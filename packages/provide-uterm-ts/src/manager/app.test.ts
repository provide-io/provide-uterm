//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { WebSocket } from "ws";
import type { SocketHandler } from "../server/ws/connection.ts";
import { loadGolden } from "../testing/golden.ts";
import { managed } from "../testing/managed.ts";
import { FakeSocket, settled } from "../testing/socket-harness.ts";
import { newAgent } from "./agent.ts";
import { createManagerApp, serveManager } from "./app.ts";
import { deriveAgentToken } from "./auth.ts";

const TOKENS = { UTERM_MANAGER_API_TOKEN: "operator", UTERM_MANAGER_WORKER_TOKEN: "fleet" }; // pragma: allowlist secret
const ORIGIN = "https://pages.example";

/** Somebody who sends requests to a manager with `env` and `config`. */
function setUp(env: Record<string, string> = {}, config = {}) {
  const made = managed({ options: { env }, config: { cors_origins: [ORIGIN], ...config } });
  const request = (path: string, { method = "GET", headers = {}, host = "localhost" } = {}) =>
    new Request(`http://${host}${path}`, { method, headers });
  return {
    ...made,
    send: async (path: string, init = {}) => made.app.handle(request(path, init)),
    open: async (path: string, init = {}) => made.app.upgrade(request(path, init)),
  };
}

const { starts } = loadGolden<{
  starts: {
    name: string;
    host: string;
    token: string | null;
    allow_unauthenticated: string | null;
    start: "open" | "refused" | "authenticated";
  }[];
}>("manager_auth_golden.json");

describe("whom a manager lets in", () => {
  // The others name no address there is, and are refused for that.
  it.each(starts.filter(({ host }) => host !== "" && host === host.trim()))("$name", async (row) => {
    const env = {
      ...(row.token !== null && { UTERM_MANAGER_API_TOKEN: row.token }),
      ...(row.allow_unauthenticated !== null && {
        UTERM_MANAGER_ALLOW_UNAUTHENTICATED: row.allow_unauthenticated,
      }),
    };
    if (row.start === "refused") {
      expect(() => setUp(env, { host: row.host })).toThrow("Manager API token is required");
      return;
    }
    const { send, events } = setUp(env, { host: row.host });
    expect((await send("/health")).status).toBe(row.start === "open" ? 200 : 401);
    expect((await send("/health", { headers: { authorization: `Bearer ${row.token}` } })).status).toBe(200);
    const hint = "Set UTERM_MANAGER_API_TOKEN to enable";
    expect(events("api_token_auth_disabled")).toMatchObject(row.start === "open" ? [{ hint }] : []);
  });

  it.each([
    ["/swarm/kill-all", "operator", 200],
    ["/swarm/kill-all", "fleet", 401],
    ["/swarm/kill-all", deriveAgentToken("fleet", "a"), 401],
    ["/agent/a/register", "fleet", 422],
    ["/agent/a/register", deriveAgentToken("fleet", "a"), 422],
    ["/agent/%61/register", deriveAgentToken("fleet", "a"), 422],
    ["/agent/b/register", deriveAgentToken("fleet", "a"), 401],
    ["/agent/a/pause", deriveAgentToken("fleet", "a"), 401],
    ["/agent/a%2Fregister", "fleet", 401],
    ["/agent/a/register", "", 401],
  ])("lets a worker do no more than speak for itself: %s", async (path, token, status) => {
    const { send } = setUp(TOKENS);
    const answer = await send(path, { method: "POST", headers: { "x-api-token": token } });
    expect(answer.status).toBe(status);
    if (status === 401) {
      expect(answer.headers.get("content-type")).toBe("application/json");
      expect(await answer.json()).toEqual({ error: "Unauthorized" });
    }
  });

  it("can keep the workers' secret from being a token itself", async () => {
    const { send } = setUp(TOKENS, { enforce_per_agent_worker_token: true });
    const status = async (token: string) =>
      (await send("/agent/a/register", { method: "POST", headers: { "x-api-token": token } })).status;
    expect(await status("fleet")).toBe(401);
    expect(await status(deriveAgentToken("fleet", "a"))).toBe(422);
  });

  it("asks for no token where there is nothing to see, by its configuration", async () => {
    const { send } = setUp(TOKENS, { auth_public_paths: ["/health"], auth_public_prefixes: ["/open/"] });
    expect((await send("/health")).status).toBe(200);
    expect((await send("/open/x")).status).toBe(404);
    expect((await send("/agents")).status).toBe(401);
  });
});

describe("what a manager does not have", () => {
  it("is not found, or not that way", async () => {
    const { send, open } = setUp();
    const nothing = await send("/nothing");
    expect([nothing.status, await nothing.json()]).toEqual([404, { detail: "Not Found" }]);
    const wrong = await send("/agent/a", { method: "GET" });
    expect([wrong.status, wrong.headers.get("allow"), await wrong.json()]).toEqual([
      405,
      "DELETE",
      { detail: "Method Not Allowed" },
    ]);
    expect((await send("/agent/a/status", { method: "PUT" })).headers.get("allow")).toBe("GET, POST");
    expect((await open("/ws/nothing")) as Response).toMatchObject({ status: 404 });
    expect((await open("/toString")) as Response).toMatchObject({ status: 404 });
  });
});

describe("a web page of another site", () => {
  it("may ask when it is one of those that are named", async () => {
    const { send } = setUp(TOKENS);
    const headers = {
      origin: ORIGIN,
      "access-control-request-method": "POST",
      "access-control-request-headers": "x-api-token",
    };
    const preflight = await send("/swarm/kill-all", { method: "OPTIONS", headers });
    expect([preflight.status, await preflight.text()]).toEqual([200, "OK"]);
    expect(Object.fromEntries(preflight.headers)).toMatchObject({
      "access-control-allow-origin": ORIGIN,
      "access-control-allow-credentials": "true",
      "access-control-allow-methods": "GET, POST, PUT, DELETE, OPTIONS",
      "access-control-allow-headers": "x-api-token",
      "access-control-max-age": "600",
      vary: "Origin",
    });
    const { "access-control-request-headers": _, ...fewer } = headers;
    const plain = await send("/swarm/kill-all", { method: "OPTIONS", headers: fewer });
    expect(plain.headers.has("access-control-allow-headers")).toBe(false);
    // It has to be able to read why it was refused.
    const refused = await send("/agents", { headers: { origin: ORIGIN } });
    expect([refused.status, refused.headers.get("access-control-allow-origin")]).toEqual([401, ORIGIN]);
  });

  it("is what the answers for one are about, and no other's", async () => {
    const { send } = setUp();
    const answer = await send("/health", { method: "OPTIONS", headers: { "access-control-request-method": "GET" } });
    expect(answer.status).toBe(405);
    expect(answer.headers.has("access-control-allow-origin")).toBe(false);
  });

  it("is refused before anything happens when it is not", async () => {
    const { app, send, open } = setUp();
    app.manager.fleet.desiredAgents = 3;
    for (const headers of [{ origin: "https://evil.example" }, { origin: "null" }]) {
      const answer = await send("/swarm/kill-all", { method: "POST", headers });
      expect([answer.status, await answer.json()]).toEqual([403, { error: "origin not allowed" }]);
      expect(answer.headers.has("access-control-allow-origin")).toBe(false);
      expect(await open("/ws/swarm", { headers })).toMatchObject({ status: 403 });
    }
    expect(app.manager.fleet.desiredAgents).toBe(3);
  });

  it("is refused under a name that leads to this machine, when being on it is all that is asked", async () => {
    const { send, open } = setUp();
    const host = "evil.example:2272";
    const own = { host, headers: { origin: `http://${host}`, host } };
    const answer = await send("/swarm/kill-all", { method: "POST", ...own });
    expect([answer.status, await answer.json()]).toEqual([403, { error: "host not allowed" }]);
    expect((await send("/agents", { host })).status).toBe(403);
    for (const almost of ["127.0.[0.1]", "[127.0.]0.1"]) {
      expect((await send("/agents", { headers: { host: almost } })).status, almost).toBe(403);
    }
    expect(await open("/ws/swarm", own)).toMatchObject({ status: 403 });
    for (const here of ["127.0.0.1:9", "[::1]:9", "[::1]", "localhost", "LOCALHOST:1"]) {
      expect((await send("/health", { headers: { host: here } })).status, here).toBe(200);
    }
  });

  it("is not asked for its name when there is a token, or nobody wants one", async () => {
    const { send } = setUp(TOKENS);
    const headers = { authorization: "Bearer operator" };
    expect((await send("/health", { host: "manager.example", headers })).status).toBe(200);
    const { send: open } = setUp({ UTERM_MANAGER_ALLOW_UNAUTHENTICATED: "1" });
    expect((await open("/health", { host: "manager.example" })).status).toBe(200);
  });

  it("is one of those the environment names, if it names any", async () => {
    const { send } = setUp({ UTERM_CORS_ORIGINS: " https://a.example, ,https://b.example " });
    expect((await send("/health", { headers: { origin: "https://b.example" } })).status).toBe(200);
    expect((await send("/health", { headers: { origin: ORIGIN } })).status).toBe(403);
  });

  it.each([
    [{}, { cors_origins: [] }, "CORS origin allowlist is empty"],
    [{ UTERM_CORS_ORIGINS: ", " }, {}, "(set UTERM_CORS_ORIGINS or cors_origins)"],
    [{ UTERM_CORS_ORIGINS: "https://a.example, *" }, {}, "CORS wildcard origin '*' is not allowed"],
    [{}, { cors_origins: ["*"] }, "CORS wildcard origin '*' is not allowed"],
  ])("cannot be any there is: %j %j", (env, config, message) => {
    expect(() => setUp(env as Record<string, string>, config)).toThrow(message);
  });
});

describe("the WebSockets of a manager", () => {
  it("tell how the fleet is whenever that changes, until the peer has gone", async () => {
    const { app, open } = setUp(TOKENS);
    const { fleet } = app.manager;
    const sent: string[] = [];
    const socket = new FakeSocket();
    socket.sendText = async (text) => void sent.push(text);
    socket.serve((await open("/ws/swarm?token=operator")) as SocketHandler);
    await socket.type("hello");
    fleet.announce();
    expect(sent.map((text) => JSON.parse(text))).toMatchObject([{ total_agents: 0 }]);
    await socket.leave();
    fleet.announce();
    expect(sent).toHaveLength(1);
  });

  it("keep the manager from stopping", async () => {
    const { app, open } = setUp({}, { auto_shutdown_enabled: true, auto_shutdown_grace_s: 0 });
    const socket = new FakeSocket().serve((await open("/ws/mcp-client")) as SocketHandler);
    let isIdle = false;
    void app.manager.idle.then(() => {
      isIdle = true;
    });
    await settled();
    expect(isIdle).toBe(false);
    await socket.leave();
    await vi.waitFor(() => expect(isIdle).toBe(true));
  });

  it.each(["", "?token=fleet", "?token=wrong"])("are closed on somebody without the token: %s", async (query) => {
    const { open, app } = setUp(TOKENS);
    const socket = new FakeSocket().serve((await open(`/ws/swarm${query}`)) as SocketHandler);
    await settled();
    expect(socket.closed).toMatchObject({ code: 4403 });
    expect(app.manager.fleet.logger).toBeDefined();
  });
});

describe("a manager that is served", () => {
  it("answers over the network, and brings back the fleet it had", async () => {
    const directory = mkdtempSync(join(tmpdir(), "uterm-manager-"));
    onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
    const state_file = join(directory, "fleet.json");
    const { app: before } = managed({ config: { state_file } }, directory);
    before.manager.fleet.agents.set("a", newAgent("a", { state: "running" }));
    before.manager.fleet.save();

    const { app } = managed({ config: { state_file, host: "localhost" } }, directory);
    const running = await serveManager(app);
    onTestFinished(() => running.close());
    expect(new URL(running.baseUrl).hostname).toBe("localhost");
    const answer = await fetch(`${running.baseUrl}/agent/a/status`);
    expect(await answer.json()).toMatchObject({ agent_id: "a", state: "stopped" });
    const socket = new WebSocket(`${running.baseUrl.replace("http", "ws")}/ws/swarm`);
    const said = new Promise((resolve) => socket.once("message", (data) => resolve(JSON.parse(String(data)))));
    await new Promise((resolve) => socket.once("open", resolve));
    await vi.waitFor(async () => {
      await fetch(`${running.baseUrl}/swarm/pause`, { method: "POST" });
      expect(await Promise.race([said, settled()])).toMatchObject({ swarm_paused: true });
    });
  });

  it("has settings of its own unless it is given others", () => {
    expect(() => createManagerApp({ port: -1 })).toThrow("port must be");
  });
});
