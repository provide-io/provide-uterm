//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A lease that was taken over HTTP ends with the right to it. What the corpus does not reach. */

import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { recording } from "../testing/recording-logger.ts";
import { ask, NOW, serve } from "../testing/served.ts";
import { as, built, HEADER_AUTH } from "../testing/sharing.ts";
import { joinWorker, settled } from "../testing/socket-harness.ts";
import { visitsOf } from "./open-doors.ts";

const ROOT = as("root", "admin");
const BOSS = { ...as("boss", "admin"), "x-uterm-tenant": "acme" };
const ACQUIRE = "/worker/s1/hijack/acquire";

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
});
afterEach(() => {
  vi.useRealTimers();
});

/** A session of a tenant, what its worker is told, and a program with an API key of the tenant. */
async function build() {
  const log = recording();
  const session = { session_id: "s1", tenant_id: "acme", visibility: "private", input_mode: "hijack" };
  const auth = { ...HEADER_AUTH.auth, api_keys_enabled: true };
  const { server, app } = built(() => serve([session], { auth }, { logger: log.logger, now: () => NOW }));
  onTestFinished(() => visitsOf(app).closeAll());
  const worker = await joinWorker(server.hub, "s1");
  const told = () => worker.news().flatMap(({ type, action }) => (type === "control" ? [action] : []));
  const { body: made } = await ask(server, "POST", "/api/keys", { name: "k", scopes: ["admin"] }, BOSS);
  const program = { "x-api-key": made.key };
  const take = async (who: Record<string, string> = program) =>
    (await ask(server, "POST", ACQUIRE, { owner: "a", lease_s: 90 }, who)).body;
  const revoke = () => ask(server, "DELETE", `/api/keys/${made.key_id}`, undefined, BOSS);
  const pass = async (seconds: number) => {
    await vi.advanceTimersByTimeAsync(seconds * 1000);
    await settled();
  };
  told();
  return { server, app, log, program, told, take, revoke, pass };
}

describe("a lease", () => {
  it("is taken back when it is no more for whoever took it, and is anybody's then", async () => {
    const { server, app, told, take, revoke, pass } = await build();
    const { hijack_id: hijackId } = await take();
    await pass(0);
    expect(server.hub.liveLease("s1", hijackId)).toBeDefined();
    await revoke();
    await pass(0);
    expect(server.hub.liveLease("s1", hijackId)).toBeUndefined();
    expect(told()).toEqual(["pause", "resume"]);
    expect(visitsOf(app).all()).toEqual([]);
    const { body: events } = await ask(server, "GET", "/api/sessions/s1/events", undefined, ROOT);
    expect(events.at(-1)).toMatchObject({ type: "hijack_released", data: { hijack_id: hijackId, owner: "a" } });
    expect((await take(ROOT)).ok).toBe(true);
  });

  it("is taken back at once when the right to it went while it was taken", async () => {
    const { server, told, take, revoke, pass } = await build();
    const paused = server.hub.appendEvent.bind(server.hub);
    vi.spyOn(server.hub, "appendEvent").mockImplementationOnce(async (...event) => {
      await revoke();
      return paused(...event);
    });
    const { hijack_id: hijackId } = await take();
    await pass(0);
    expect(server.hub.liveLease("s1", hijackId)).toBeUndefined();
    expect(told()).toEqual(["pause", "resume"]);
  });

  it("is looked after no more once it was given back, or has run out", async () => {
    const { server, app, program, take, pass } = await build();
    const { hijack_id: first } = await take();
    await ask(server, "POST", `/worker/s1/hijack/${first}/release`, undefined, program);
    expect(visitsOf(app).of("s1")).toHaveLength(1);
    await take();
    // The last one went as this one came.
    expect(visitsOf(app).of("s1")).toHaveLength(1);
    await pass(120);
    expect(visitsOf(app).all()).toEqual([]);
  });

  it("that has run out by the time its right ends is not taken back", async () => {
    const { server, app, told, take, pass } = await build();
    const { hijack_id: hijackId } = await take();
    const [visit] = visitsOf(app).of("s1");
    const release = vi.spyOn(server.hub.lease, "releaseRest");
    Object.assign(server.hub.liveLease("s1", hijackId) ?? {}, { leaseExpiresAt: 0 });
    visit?.finish({ code: 4403, reason: "", status: 403, detail: "" });
    await pass(0);
    expect(release).not.toHaveBeenCalled();
    expect([told(), visitsOf(app).all()]).toEqual([["pause"], []]);
  });

  it("that cannot be taken back is known to whoever runs the server", async () => {
    const { server, app, log, take, revoke, pass } = await build();
    await take();
    const error = new Error("no such worker");
    vi.spyOn(server.hub.lease, "releaseRest").mockRejectedValueOnce(error);
    await revoke();
    await pass(0);
    expect(log.events("lease_end_failed")).toEqual([{ error: "Error", worker_id: "s1" }]);
    expect(visitsOf(app).all()).toEqual([]);
  });
});
