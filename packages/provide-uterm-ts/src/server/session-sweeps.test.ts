//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Sessions that are idle or stopped for long, and recordings that are old. */

import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import type { SessionLifecycle } from "../bridge/index.ts";
import { loadGolden, loadSpec, must } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { recording } from "../testing/recording-logger.ts";
import { NOW, serve } from "../testing/served.ts";
import { built } from "../testing/sharing.ts";
import { joinBrowser, joinWorker, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { deleteOldRecordings, disconnectIdle, expiredRecordings, removeStopped } from "./session-sweeps.ts";

const { retention_s: RETENTION_S, sweeps: SWEEPS } = loadGolden<{
  retention_s: number;
  sweeps: {
    name: string;
    ages_s: Record<string, number>;
    sessions: Record<string, SessionLifecycle>;
    deleted: string[];
  }[];
}>("recordingsweep_golden.json");

const NAMES = ["s1", "s2", "s3"];

/** A server with three sessions, and what it wrote down. */
function build(document: Record<string, unknown>) {
  const log = recording();
  const auth = { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN };
  const sessions = NAMES.map((session_id) => ({ session_id }));
  return { ...built(() => serve(sessions, { auth, ...document }, { logger: log.logger })), log };
}

describe("a session from which nothing comes", () => {
  /** A server on which a worker of each session was last heard so many seconds ago. */
  async function silent(timeoutS: number, ...seconds: number[]) {
    const { server, app, log } = build({ session_idle_timeout_s: timeoutS });
    const workers = [];
    for (const [index, silentFor] of seconds.entries()) {
      const name = NAMES[index] as string;
      workers.push(await joinWorker(server.hub, name));
      must(server.hub.registry.get(name), "a worker").lastActivityAt -= silentFor;
    }
    return { server, app, log, workers };
  }

  it("is disconnected when nobody watches it and its time is over", async () => {
    const { app, log, workers } = await silent(100, 101, 90, 200);
    await disconnectIdle(app);
    expect(workers.map(({ closed }) => closed?.code)).toEqual([1000, undefined, 1000]);
    expect(log.events("session_idle_timeout")).toEqual([{ idle_s: 101 }, { idle_s: 200 }]);
  });

  it("stays while somebody watches it", async () => {
    const { server, app, workers } = await silent(100, 200);
    const browser = await joinBrowser(server.hub, { workerId: "s1" });
    must(server.hub.registry.get("s1"), "a worker").lastActivityAt -= 200;
    await disconnectIdle(app);
    expect(workers[0]?.closed).toBeUndefined();
    await browser.leave();
  });

  it("stays without a timeout", async () => {
    const { app, log, workers } = await silent(0, 200);
    await disconnectIdle(app);
    expect(workers[0]?.closed).toBeUndefined();
    expect(log.lines.filter(({ event }) => event.startsWith("session_idle"))).toEqual([]);
  });
});

describe("a session that was stopped", () => {
  it.each([
    [0, 100.5, NAMES],
    [100, 100.5, ["s2", "s3"]],
    [100, 100, ["s2", "s3"]],
    [101, 100.5, NAMES],
  ])("is removed after %i seconds when it was stopped for %f, and no other", async (retentionS, ageS, left) => {
    const { server, app, log } = build({ session_retention_s: retentionS });
    server.registry.setState("s1", { lifecycle_state: "stopped", stopped_at: NOW - ageS });
    server.registry.setState("s2", { lifecycle_state: "error", stopped_at: NOW - 200 });
    server.registry.setState("s3", { lifecycle_state: "stopped", stopped_at: null });
    await removeStopped(app);
    expect(server.registry.statuses().map(({ session_id }) => session_id)).toEqual(left);
    expect(log.events("session_retention_sweep")).toEqual(left.length < 3 ? [{ age_s: 100 }] : []);
  });

  it("does not keep the others when it cannot be removed", async () => {
    const { server, app, log } = build({ session_retention_s: 1 });
    for (const name of NAMES) {
      server.registry.setState(name, { lifecycle_state: "stopped", stopped_at: NOW - 5 });
    }
    const error = new Error("not this one");
    vi.spyOn(app.sessions, "remove").mockRejectedValueOnce(error);
    await removeStopped(app);
    expect(server.registry.statuses().map(({ session_id }) => session_id)).toEqual(["s1"]);
    expect(log.events("session_retention_sweep_error")).toEqual([{ age_s: 5, error: "Error" }]);
  });
});

describe("a recording", () => {
  it.each(SWEEPS)("goes as in the reference: $name", ({ ages_s, sessions, deleted }) => {
    const alive = Object.keys(sessions).filter((name) => sessions[name] !== "stopped");
    expect(expiredRecordings(new Map(Object.entries(ages_s)), RETENTION_S, alive)).toEqual(deleted);
  });

  /** A server that records into a directory with a file for each name, all as old. */
  function recorded(settings: Record<string, unknown>, files: string[], ageS: number) {
    const directory = mkdtempSync(join(tmpdir(), "uterm-sweeps-"));
    onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
    for (const name of files) {
      writeFileSync(join(directory, name), "{}\n");
      utimesSync(join(directory, name), NOW - ageS, NOW - ageS);
    }
    return { directory, ...build({ recording: { directory, ...settings } }) };
  }

  it("is deleted when it is old, unless its session is alive", async () => {
    const files = ["gone.jsonl", "notes.txt", "s1.jsonl", "s2.jsonl", "s3.jsonl"];
    const { directory, server, app, log } = recorded({ retention_s: 100 }, files, 101.5);
    server.registry.setState("s1", { lifecycle_state: "running" });
    server.registry.setState("s2", { lifecycle_state: "error" });
    server.registry.setState("s3", { lifecycle_state: "stopped" });
    await deleteOldRecordings(app);
    expect(readdirSync(directory).toSorted()).toEqual(["notes.txt", "s1.jsonl", "s2.jsonl"]);
    expect(log.events("recording_retention_sweep")).toEqual([{ age_s: 101 }, { age_s: 101 }]);
  });

  it.each([
    [{ retention_s: 0 }, 1e6],
    [{ retention_s: 100 }, 99],
    [{ retention_s: 100, store_type: "memory" }, 1e6],
  ])("stays with %j at %i seconds", async (settings, ageS) => {
    const { directory, app } = recorded(settings, ["gone.jsonl"], ageS);
    await deleteOldRecordings(app);
    expect(existsSync(join(directory, "gone.jsonl"))).toBe(true);
  });

  it("does not keep the others when it cannot be deleted", async () => {
    const { marker, events } = loadSpec<{ marker: string; events: [string, string] }>("sweep_diagnostics.json");
    const { directory, app, log } = recorded({ retention_s: 1 }, [`${marker}.jsonl`], 50);
    mkdirSync(join(directory, "a.jsonl"));
    utimesSync(join(directory, "a.jsonl"), NOW - 50, NOW - 50);
    await deleteOldRecordings(app);
    expect(readdirSync(directory)).toEqual(["a.jsonl"]);
    expect(log.events(events[0])).toEqual([{ age_s: 50 }]);
    expect(log.events(events[1])).toEqual([{ age_s: 50, error: expect.any(String) }]);
    expect(JSON.stringify(log.lines)).not.toContain(marker);
  });

  it("may go while they are looked at", async () => {
    const { directory, app, log } = recorded({ retention_s: 1 }, ["b.jsonl"], 50);
    // Listed, and then not found.
    symlinkSync(join(directory, "nowhere"), join(directory, "a.jsonl"));
    await deleteOldRecordings(app);
    expect(readdirSync(directory)).toEqual(["a.jsonl"]);
    expect(log.events("recording_retention_sweep_error")).toEqual([]);
  });

  it("may be deleted by somebody else before", async () => {
    const { directory, app, log } = recorded({ retention_s: 1 }, ["a.jsonl", "b.jsonl"], 50);
    const info = vi.spyOn(app.hub.logger, "info");
    info.mockImplementationOnce(() => rmSync(join(directory, "b.jsonl")));
    await deleteOldRecordings(app);
    expect(info).toHaveBeenCalledTimes(2);
    expect(log.events("recording_retention_sweep_error")).toEqual([]);
  });

  it("need not be there, nor the directory they are in", async () => {
    const { directory, app, log } = recorded({ retention_s: 1 }, [], 0);
    rmSync(directory, { recursive: true });
    await deleteOldRecordings(app);
    expect(log.lines.filter(({ event }) => event.startsWith("recording_"))).toEqual([]);
  });
});
