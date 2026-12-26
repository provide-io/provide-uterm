//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How long the program that shares a session may stay, by the corpus of the reference. */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import { must } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, NOW, serve } from "../testing/served.ts";
import { as, built, CAROL, HEADER_AUTH } from "../testing/sharing.ts";
import { FakeSocket, joinBrowser, settled, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { WITHDRAWN } from "../testing/withdrawn.ts";
import { visitsOf } from "./open-doors.ts";
import { type Tunnels, tunnelsOf } from "./tunnels.ts";
import type { SocketHandler } from "./ws/connection.ts";

const { agents, ends, forgotten } = WITHDRAWN;
const HERE = "192.0.2.7";
const ELSEWHERE = "192.0.2.8";
const TTL_S = 60;
const { code, reason } = ends.tunnel;

/** A server with a session that is shared, on a clock that can be set. */
function sharing(isBound = false) {
  const clock = { now: NOW };
  const log = recording();
  const { server, app } = built(() =>
    serve(
      [{ session_id: "s1", connector_type: "shell" }],
      { ...HEADER_AUTH, tunnel: { ip_binding: isBound } },
      {
        now: () => clock.now,
        logger: log.logger,
      },
    ),
  );
  onTestFinished(() => visitsOf(app).closeAll());
  const tunnels = tunnelsOf(app);
  const open = (clientAddress = HERE) => tunnels.open("s1", { type: "terminal", ttlS: TTL_S, clientAddress });
  /** What an agent gets that comes with `token` from where they all do. */
  async function asks(token: string): Promise<Response | SocketHandler> {
    const headers = { authorization: `Bearer ${token}`, ...as("somebody", "admin") };
    return server.app.upgrade(new Request("http://127.0.0.1/tunnel/s1", { headers }), HERE);
  }
  /** An agent that is let in with `token`. */
  async function agent(token: string): Promise<FakeSocket> {
    const opened = await asks(token);
    const socket = new FakeSocket().serve(opened as SocketHandler);
    onTestFinished(() => socket.leave());
    await settled();
    return socket;
  }
  return { server, app, clock, log, tunnels, open, asks, agent };
}

/** What is done to the tunnel, by its name in the corpus. */
const HAPPENS: Record<string, (tunnels: Tunnels, clock: { now: number }, open: () => unknown) => void> = {
  nothing: () => undefined,
  "it has an end": () => undefined,
  "it ends": (_tunnels, clock) => {
    clock.now = NOW + TTL_S;
  },
  "it ended a while ago": (tunnels, clock) => {
    clock.now = NOW + 2 * TTL_S;
    tunnels.sweep();
  },
  "the tokens are revoked": (tunnels) => void tunnels.end("s1"),
  "the tokens are rotated": (_tunnels, _clock, open) => void open(),
  "it was bound to the agent's address": () => undefined,
};

describe("the agent of a tunnel", () => {
  it.each(agents.filter(({ change }) => HAPPENS[change]))("$came_with, $change", async (row) => {
    const { clock, tunnels, open, asks, agent } = sharing(row.tokens?.issued_to !== undefined);
    const { workerToken } = open();
    const token = row.came_with === "tunnel" ? workerToken : WORKER_TOKEN;
    const socket = await agent(token);
    expect(socket.closed).toBeUndefined();
    must(HAPPENS[row.change], row.change)(tunnels, clock, open);
    await settled();
    expect(socket.closed).toEqual(row.as === null ? undefined : { code, reason });
    const again = await asks(token);
    expect(again instanceof Response ? again.status : 101).toBe(row.let_in ? 101 : 401);
  });

  it.each(
    // Every tunnel here has an end.
    forgotten.filter(({ expires_in_s: left }) => left !== null),
  )("keeps its token from being forgotten: %j", async (row) => {
    const { clock, tunnels, open, agent } = sharing();
    const { workerToken } = open();
    const other = tunnels.open("s2", { type: "terminal", ttlS: 2 * TTL_S, clientAddress: HERE });
    if (row.agent !== null) {
      await agent(row.agent === "tunnel" ? workerToken : WORKER_TOKEN);
    }
    clock.now = NOW + TTL_S - (row.expires_in_s as number);
    tunnels.sweep();
    expect(tunnels.typeOf("s1")).toBe(row.forgotten ? undefined : "terminal");
    if (row.expires_in_s === -1) {
      expect(tunnels.expiryOf("s2")).toBe(other.expiresAt);
    }
  });

  it("is let in from the address alone that its token was given to", async () => {
    const { open, asks, agent } = sharing(true);
    expect(await asks(open(ELSEWHERE).workerToken)).toMatchObject({ status: 401 });
    expect((await agent(WORKER_TOKEN)).closed).toBeUndefined();
  });

  it.each([
    ["has run out", false],
    ["was forgotten since", true],
  ])("is ended by a revocation though its token %s", async (_what, isSwept) => {
    const { clock, tunnels, open, agent, server } = sharing();
    const socket = await agent(open().workerToken);
    clock.now = NOW + 2 * TTL_S;
    if (isSwept) {
      tunnels.sweep();
    }
    await ask(server, "DELETE", "/api/tunnels/s1/tokens", undefined, CAROL);
    await settled();
    expect(socket.closed).toEqual({ code, reason });
  });

  it("is looked at by the clock too, and goes on, whatever becomes of it", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    onTestFinished(() => void vi.useRealTimers());
    const { clock, tunnels, open, agent } = sharing();
    const socket = await agent(open().workerToken);
    clock.now = NOW + 2 * TTL_S;
    tunnels.sweep();
    await vi.advanceTimersByTimeAsync(3 * WITHDRAWN.every_s * 1000);
    expect(socket.closed).toBeUndefined();
  });

  it("tells who watches that it is gone, and the log how", async () => {
    const { server, app, log, open, agent } = sharing();
    const { workerToken } = open();
    const browser = await joinBrowser(server.hub, { workerId: "s1" });
    onTestFinished(() => browser.leave());
    const socket = await agent(workerToken);
    browser.news();
    expect((await ask(server, "DELETE", "/api/tunnels/s1/tokens", undefined, CAROL)).status).toBe(200);
    await settled();
    expect(socket.closed).toEqual({ code, reason });
    expect(browser.news()).toContainEqual(expect.objectContaining({ type: "worker_disconnected" }));
    expect(log.events("withdrawal_ended")).toEqual([{ session_id: "s1", door: "agent", code }]);
    expect(visitsOf(app).all()).toEqual([]);
  });

  it("is not begun for one whose token is changed while it connects", async () => {
    const { server, open } = sharing();
    const headers = { authorization: `Bearer ${open().workerToken}` };
    const opened = await server.app.upgrade(new Request("http://127.0.0.1/tunnel/s1", { headers }), HERE);
    open();
    const socket = new FakeSocket().serve(opened as SocketHandler);
    await socket.leave();
    expect(socket.closed).toEqual({ code, reason });
    expect(server.hub.registry.get("s1")?.workerWs).toBeUndefined();
  });

  it("is no viewer whose tokens can be revoked, whoever a proxy says it is", async () => {
    const { server, open, agent } = sharing();
    const socket = await agent(open().workerToken);
    expect((await ask(server, "POST", "/api/sessions/s1/viewers/revoke", undefined, CAROL)).status).toBe(200);
    await settled();
    expect(socket.closed).toBeUndefined();
  });

  it("ends with the session it shares", async () => {
    const { server, open, agent } = sharing();
    const socket = await agent(open().workerToken);
    expect((await ask(server, "DELETE", "/api/sessions/s1", undefined, CAROL)).status).toBe(200);
    await settled();
    expect(socket.closed).toEqual({ code, reason });
  });
});
