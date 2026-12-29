//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { FakeLeaseHub, FakeWorkerSocket, session } from "../testing/lease-harness.ts";
import { HijackLeaseManager, type InputMode, WorkerRegistry, WorkerTermState } from "./index.ts";

const LEASE_S = 30;

function setup(mode: InputMode = "hijack") {
  const clock = { now: 1000 };
  const hub = new FakeLeaseHub();
  hub.now = () => clock.now;
  const registry = new WorkerRegistry<WorkerTermState>();
  const state = new WorkerTermState({ now: hub.now });
  state.workerWs = new FakeWorkerSocket();
  state.inputMode = mode;
  registry.put("w", state);
  const lease = new HijackLeaseManager({ registry, hub, dashboardLeaseSeconds: LEASE_S, now: hub.now });
  return { clock, hub, state, lease, ws: {}, other: {} };
}

const KEYS = { type: "input", data: "ls\r" };

describe("the ownership generation", () => {
  it("moves with every change of the worker or of who holds it, and with nothing else", () => {
    const state = new WorkerTermState();
    const steps: Array<Partial<Pick<WorkerTermState, "workerWs" | "hijackOwner" | "hijackSession">>> = [
      { workerWs: new FakeWorkerSocket() },
      { hijackOwner: {} },
      { hijackSession: session(5) },
      { workerWs: new FakeWorkerSocket() },
      { hijackOwner: undefined },
      { hijackSession: undefined },
      { workerWs: undefined },
    ];
    for (const [index, step] of steps.entries()) {
      Object.assign(state, step);
      expect(state.ownershipGeneration).toBe(index + 1);
      // The same again changes nothing, and neither does a renewal.
      Object.assign(state, step, { hijackOwnerExpiresAt: index });
      expect(state.ownershipGeneration).toBe(index + 1);
      expect(state).toMatchObject(step);
    }
  });
});

describe("capturing who may type", () => {
  it("gives the holder of the lease the generation, and extends the lease", () => {
    const { lease, state, ws, other, clock } = setup();
    expect(lease.captureInputOwnership("w", ws)).toBeUndefined();
    expect(lease.captureDashboardOwnership("w", ws)).toBeUndefined();
    state.hijackOwner = ws;
    state.hijackOwnerExpiresAt = clock.now + 1;
    expect(lease.captureInputOwnership("w", ws)).toBe(state.ownershipGeneration);
    expect(state.hijackOwnerExpiresAt).toBe(clock.now + LEASE_S);
    clock.now += 5;
    expect(lease.captureDashboardOwnership("w", ws)).toBe(state.ownershipGeneration);
    expect(state.hijackOwnerExpiresAt).toBe(clock.now + LEASE_S);
    expect(lease.captureInputOwnership("w", other)).toBeUndefined();
    expect(lease.captureDashboardOwnership("w", other)).toBeUndefined();
    clock.now += LEASE_S;
    expect(lease.captureDashboardOwnership("w", ws)).toBeUndefined();
  });

  it("goes by the role in open mode, where a lease is nobody's", () => {
    const { lease, state, ws, other } = setup("open");
    state.browsers.set(ws, "operator");
    state.browsers.set(other, "viewer");
    expect(lease.captureInputOwnership("w", ws)).toBe(state.ownershipGeneration);
    expect(state.hijackOwnerExpiresAt).toBeUndefined();
    expect(lease.captureInputOwnership("w", other)).toBeUndefined();
    expect(lease.captureDashboardOwnership("w", ws)).toBeUndefined();
  });

  it("knows no worker that is not there", () => {
    const { lease, ws } = setup();
    expect(lease.captureInputOwnership("gone", ws)).toBeUndefined();
    expect(lease.captureDashboardOwnership("gone", ws)).toBeUndefined();
  });
});

describe("sending what was typed", () => {
  it("delivers under the generation it was typed under, and extends the lease", async () => {
    const { lease, state, ws, hub, clock } = setup();
    await lease.tryAcquireWs("w", ws);
    clock.now += 5;
    expect(await lease.sendOwned("w", KEYS, ws, state.ownershipGeneration)).toBeUndefined();
    expect(hub.sent).toEqual([KEYS]);
    expect(state.hijackOwnerExpiresAt).toBe(clock.now + LEASE_S);
  });

  it("delivers nothing once the lease was given up and taken again", async () => {
    const { lease, state, ws, hub } = setup();
    await lease.tryAcquireWs("w", ws);
    const typedUnder = state.ownershipGeneration;
    await lease.tryReleaseWs("w", ws);
    expect(await lease.sendOwned("w", KEYS, ws, typedUnder)).toBe("invalid_owner");
    await lease.tryAcquireWs("w", ws);
    expect(await lease.sendOwned("w", KEYS, ws, typedUnder)).toBe("invalid_owner");
    expect(await lease.sendOwned("gone", KEYS, ws, typedUnder)).toBe("invalid_owner");
    expect(hub.sent).toEqual([]);
  });

  it("says when there is no worker to deliver to", async () => {
    const { lease, state, ws, hub } = setup();
    await lease.tryAcquireWs("w", ws);
    hub.sendWorker = async () => false;
    expect(await lease.sendOwned("w", KEYS, ws, state.ownershipGeneration)).toBe("no_worker");
  });
});

describe("sending to a worker nobody holds", () => {
  it("stops when somebody has taken it", async () => {
    const { lease, state, ws, hub, clock } = setup();
    const resume = { type: "control", action: "resume" };
    expect(await lease.sendIfUnowned("w", resume)).toBe(true);
    await lease.tryAcquireWs("w", ws);
    expect(await lease.sendIfUnowned("w", resume)).toBe(false);
    await lease.tryReleaseWs("w", ws);
    state.hijackSession = session(clock.now + 1);
    expect(await lease.sendIfUnowned("w", resume)).toBe(false);
    expect(await lease.sendIfUnowned("gone", resume)).toBe(false);
    expect(hub.sent).toEqual([resume]);
  });
});

describe("taking a hijack back", () => {
  it("gives a free worker to whoever had it", () => {
    const { lease, state, ws, clock } = setup();
    expect(lease.tryReclaimWs("w", ws)).toEqual({ ok: true, competing: false });
    expect(state.hijackOwner).toBe(ws);
    expect(state.hijackOwnerExpiresAt).toBe(clock.now + LEASE_S);
  });

  it("names a rival as the reason", async () => {
    const { lease, state, ws, other, clock } = setup();
    await lease.tryAcquireWs("w", other);
    expect(lease.tryReclaimWs("w", ws)).toEqual({ ok: false, competing: true });
    await lease.tryReleaseWs("w", other);
    state.hijackSession = session(clock.now + 1);
    expect(lease.tryReclaimWs("w", ws)).toEqual({ ok: false, competing: true });
  });

  it.each<[string, string, Partial<WorkerTermState>]>([
    ["the worker is not known", "gone", {}],
    ["the worker is not connected", "w", { workerWs: undefined }],
    ["input is open", "w", { inputMode: "open" }],
    ["a lease is being taken", "w", { hijackPending: "h1" }],
    ["a lapsed lease was not cleared yet", "w", { hijackOwner: {}, hijackOwnerExpiresAt: 1 }],
  ])("gives nothing while %s", (_name, workerId, given) => {
    const { lease, state, ws } = setup();
    Object.assign(state, given);
    const before = state.hijackOwner;
    expect(lease.tryReclaimWs(workerId, ws)).toEqual({ ok: false, competing: false });
    expect(state.hijackOwner).toBe(before);
  });
});
