//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The programs that share a session: who may be one, and how the whole works over real connections. */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import { WebSocket } from "ws";
import { anonymousPrincipal } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { ask, converse, serve } from "../testing/served.ts";
import { as, built, HEADER_AUTH } from "../testing/sharing.ts";
import { FakeSocket, joinBrowser, settled, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { CHANNEL_DATA, CHANNEL_HTTP } from "../tunnel/index.ts";
import { InterceptGate, parseActionMessage, TunnelClient, type TunnelSocket } from "../tunnelclient/index.ts";
import type { AppServices, RouteCall } from "./feature.ts";
import { serveApp } from "./node-http.ts";
import { visitAt } from "./open-doors.ts";
import { SessionHub } from "./session-hub.ts";
import { TUNNELS } from "./tunnel-routes.ts";
import { tunnelsOf } from "./tunnels.ts";
import type { SocketHandler } from "./ws/connection.ts";

const { worker_admission: ADMISSION } = loadGolden<{
  worker_admission: {
    allow_workers_without_token: boolean;
    hub_token: string | null;
    presented: string | null;
    tunnel_token: string | null;
    tunnel: boolean;
  }[];
}>("security_identity_golden.json");

const ALICE = as("alice", "operator");
const agent = (token: string) => ({ authorization: `Bearer ${token}` });

/** A server on which alice has made a tunnel. */
async function shared() {
  const { server, app } = built(() => serve([], HEADER_AUTH));
  const { status, body } = await ask(server, "POST", "/api/tunnels", { tunnel_type: "http" }, ALICE);
  expect(status).toBe(200);
  const { tunnel_id: id, worker_token: token } = body as Record<string, string>;
  const session = async () => (await ask(server, "GET", `/api/sessions/${id}`, undefined, ALICE)).body;
  return { server, app, id: id as string, token: token as string, session };
}

describe("who may share a session", () => {
  it.each(ADMISSION)("$hub_token, its own $tunnel_token, presented $presented", async (row) => {
    const hub = new SessionHub({
      workerToken: row.hub_token,
      allowWorkersWithoutToken: row.allow_workers_without_token,
    });
    const app: AppServices = { ...built(() => serve([{ session_id: "w1" }], HEADER_AUTH)).app, hub };
    let { presented } = row;
    if (row.tunnel_token !== null) {
      const { workerToken } = tunnelsOf(app).open("w1", { type: "http", ttlS: 60, clientAddress: undefined });
      presented = presented === row.tunnel_token ? workerToken : presented;
    }
    const request = new Request("http://127.0.0.1/tunnel/w1", presented === null ? {} : { headers: agent(presented) });
    const params = { worker_id: "w1" };
    const visit = visitAt("agent", { params, principal: anonymousPrincipal() });
    const call = { params, request, visit } as unknown as RouteCall;
    const opened = await TUNNELS.sockets?.[0]?.open(app, call);
    if (!row.tunnel) {
      expect(opened).toMatchObject({ status: 401 });
      return;
    }
    const socket = new FakeSocket().serve(opened as SocketHandler);
    await settled();
    expect(hub.registry.get("w1")?.workerWs).toBeDefined();
    await socket.leave();
  });

  it("is its own program and nobody else's", async () => {
    const { server, app, id, token } = await shared();
    const other = tunnelsOf(app).open("other", { type: "http", ttlS: 60, clientAddress: undefined }).workerToken;
    for (const wrong of [other, "rubbish", ""]) {
      expect([wrong, await converse(server, `/tunnel/${id}`, agent(wrong))]).toEqual([wrong, 401]);
    }
    // Whoever signed in is no program of this tunnel.
    expect(await converse(server, `/tunnel/${id}`, ALICE)).toBe(401);
    expect(await converse(server, "/tunnel/a%20b", agent(WORKER_TOKEN))).toBe(422);
    for (const right of [token, WORKER_TOKEN]) {
      const socket = (await converse(server, `/tunnel/${id}`, agent(right))) as FakeSocket;
      await settled();
      expect(server.hub.registry.get(id)?.workerWs).toBeDefined();
      await socket.leave();
    }
  });

  it("is not one whose token is another before it is served", async () => {
    const { server, app, id, token, session } = await shared();
    const upgrade = new Request(`http://127.0.0.1/tunnel/${id}`, { headers: agent(token) });
    const opened = (await server.app.upgrade(upgrade)) as SocketHandler;
    tunnelsOf(app).open(id, { type: "http", ttlS: 60, clientAddress: undefined });
    const before = await session();
    const socket = new FakeSocket().serve(opened);
    await settled();
    expect(socket.closed).toBeDefined();
    // Nor was it for a moment, or the session would say since when it is stopped.
    expect(await session()).toEqual(before);
    await socket.leave();
  });
});

describe("a session that is shared", () => {
  it("runs while its program is there", async () => {
    const { server, id, token, session } = await shared();
    expect(await session()).toMatchObject({ lifecycle_state: "stopped", connected: false });
    const socket = (await converse(server, `/tunnel/${id}`, agent(token))) as FakeSocket;
    await settled();
    expect(await session()).toMatchObject({
      lifecycle_state: "running",
      connected: true,
      last_error: null,
      stopped_at: null,
    });
    await socket.leave();
    const { stopped_at, ...gone } = await session();
    expect(gone).toMatchObject({ lifecycle_state: "stopped", connected: false });
    expect(stopped_at).toEqual(expect.any(Number));
  });

  it("is a web server whose exchanges a browser watches, holds and drops", async () => {
    const { server, id, token } = await shared();
    const running = await serveApp(server.app);
    onTestFinished(() => running.close());
    const client = new TunnelClient({ url: `${running.baseUrl.replace("http", "ws")}/tunnel/${id}`, token, connect });
    await client.connect();
    onTestFinished(() => client.close());
    await client.openTerminal(80, 24);

    const gate = new InterceptGate();
    const reading = (async () => {
      for (;;) {
        const { channel, payload } = await client.recv();
        const text = new TextDecoder().decode(payload);
        if (channel === CHANNEL_DATA) {
          return text;
        }
        const message = JSON.parse(text);
        if (message.type === "http_intercept_toggle") {
          gate.enabled = message.enabled;
        } else {
          gate.resolve(message.id, parseActionMessage(message));
        }
      }
    })();

    await vi.waitFor(() => expect(server.hub.registry.get(id)?.inputMode).toBe("open"));
    const browser = await joinBrowser(server.hub, { workerId: id });
    await browser.say({ type: "http_intercept_toggle", enabled: true });
    await vi.waitFor(() => expect(gate.enabled).toBe(true));
    const decision = gate.awaitDecision("r1");
    const request = { type: "http_req", id: "r1", url: "/held", intercepted: true };
    await client.sendData(new TextEncoder().encode(JSON.stringify(request)), CHANNEL_HTTP);
    await vi.waitFor(() => expect(browser.of("http_req")).toEqual([{ ...request, _channel: "http" }]));
    await browser.say({ type: "http_action", id: "r1", action: "drop" });
    expect(await decision).toMatchObject({ action: "drop" });
    await browser.say({ type: "input", data: "né\r" });
    expect(await reading).toBe("né\r");
    await browser.leave();
  });
});

/** The socket of a program, with one of `ws`. */
async function connect(url: string, headers: Record<string, string>): Promise<TunnelSocket> {
  const socket = new WebSocket(url, { headers });
  const unread: Uint8Array[] = [];
  let wake = () => {};
  socket.on("message", (data: Buffer) => {
    unread.push(data);
    wake();
  });
  await new Promise<void>((resolve, reject) => {
    socket.once("open", resolve);
    socket.once("error", reject);
  });
  return {
    send: (data) => new Promise((resolve, reject) => socket.send(data, (error) => (error ? reject(error) : resolve()))),
    recv: async () => {
      while (unread.length === 0) {
        await new Promise<void>((resolve) => {
          wake = resolve;
        });
      }
      return unread.shift() as Uint8Array;
    },
    close: async () => socket.close(),
    isOpen: () => socket.readyState === WebSocket.OPEN,
  };
}
