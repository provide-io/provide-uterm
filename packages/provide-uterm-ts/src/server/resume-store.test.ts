//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Resume tokens in a control plane: the same as those in memory, and there after a restart. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished } from "vitest";
import { bootstrapControlPlane, type ControlPlaneBackend } from "../controlplane/index.ts";
import { RESUME_TTL_S } from "../hub/index.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { converse, NOW, serve } from "../testing/served.ts";
import { type FakeSocket, joinWorker, settled, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { ControlPlaneResumeStore } from "./resume-store.ts";

const BACKENDS: readonly ControlPlaneBackend[] = ["memory", "sqlite"];

describe.each(BACKENDS)("a token in %s", (backend) => {
  async function store() {
    const plane = bootstrapControlPlane({ backend });
    await plane.migrate();
    const clock = { now: NOW };
    return { plane, clock, tokens: new ControlPlaneResumeStore(plane, () => clock.now) };
  }

  it("keeps what a connection was, and nobody can guess it", async () => {
    const { tokens } = await store();
    const token = await tokens.create("w", "admin", "ann");
    expect(token).toMatch(/^[0-9a-f]{64}$/);
    expect(await tokens.create("w", "admin")).not.toBe(token);
    expect(await tokens.get(token)).toEqual({
      token,
      workerId: "w",
      role: "admin",
      expiresAt: NOW + RESUME_TTL_S,
      createdAt: NOW,
      holder: "ann",
      wasHijackOwner: false,
    });
  });

  it("is given up once, and is not used up by looking", async () => {
    const { plane, clock, tokens } = await store();
    const token = await tokens.create("w", "viewer");
    await tokens.get(token);
    clock.now += 1;
    expect((await tokens.consume(token))?.token).toBe(token);
    expect(await tokens.consume(token)).toBeUndefined();
    expect(await tokens.get(token)).toBeUndefined();
    // It is gone since then, for whoever clears away what is old.
    expect(await plane.reap({ now: NOW + 101, retentionS: 100 })).toBe(0);
    expect(await plane.reap({ now: NOW + 102, retentionS: 100 })).toBe(1);
  });

  it("notes who held the hijack, if it is known", async () => {
    const { tokens } = await store();
    const token = await tokens.create("w", "admin");
    await tokens.markHijackOwner("unknown");
    expect(await tokens.get("unknown")).toBeUndefined();
    await tokens.markHijackOwner(token);
    expect((await tokens.get(token))?.wasHijackOwner).toBe(true);
    await tokens.revoke(token);
    expect(await tokens.get(token)).toBeUndefined();
  });

  it("is no longer good once it has expired", async () => {
    const { clock, tokens } = await store();
    const token = await tokens.create("w", "viewer");
    clock.now += RESUME_TTL_S;
    expect(await tokens.get(token)).toBeDefined();
    clock.now += 0.5;
    expect(await tokens.get(token)).toBeUndefined();
    expect(await tokens.consume(token)).toBeUndefined();
  });
});

describe("a browser that comes back after a restart", () => {
  const SESSION = { session_id: "s1" };

  /** A server that keeps its tokens in the file `path`, with a worker and a browser in its session. */
  async function running(path: string, now: number) {
    const document = {
      auth: { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN },
      control_plane: { backend: "sqlite", database_url: path },
    };
    const server = serve([SESSION], document, { now: () => now });
    const stop = await server.app.start();
    await joinWorker(server.hub, "s1");
    const browser = (await converse(server, "/ws/browser/s1/term")) as FakeSocket;
    await settled();
    return { stop, browser };
  }

  it("is known by its token, once", async () => {
    const directory = mkdtempSync(join(tmpdir(), "uterm-resume-"));
    onTestFinished(() => rmSync(directory, { recursive: true }));
    const path = join(directory, "cp.db");
    const first = await running(path, NOW);
    const token = first.browser.of("hello")[0]?.resume_token;
    await first.browser.leave();
    await first.stop();

    const { stop, browser } = await running(path, NOW + 5);
    await browser.say({ type: "resume", token });
    expect(browser.of("hello").map((frame) => frame.resumed ?? false)).toEqual([false, true]);
    await browser.say({ type: "resume", token });
    expect(browser.of("hello")).toHaveLength(2);
    await browser.leave();
    await stop();
    // Each change is waited for until it is on disk, which others may keep busy.
  }, 60_000);
});
