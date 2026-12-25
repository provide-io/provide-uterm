//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a session shows, and how old that is. */

import { describe, expect, it } from "vitest";
import { ask, NOW, serve, VIEWER } from "../testing/served.ts";
import { stampSnapshotFreshness } from "./session-output-routes.ts";

const SNAPSHOT = "/api/sessions/s1/snapshot";

describe("saying how old a snapshot is, and where it came from", () => {
  // A cached screen is byte-identical to a live one, so an idle terminal and a
  // worker that stopped answering an hour ago render exactly the same. These
  // three fields are the only thing that tells them apart.

  it("dates a snapshot from its timestamp, in milliseconds", () => {
    expect(stampSnapshotFreshness({ ts: NOW - 30.0019 }, { now: NOW }).snapshot_age_ms).toBe(30_001);
  });

  it("clamps a timestamp from the future to zero", () => {
    // Clock skew between the worker and this process. A negative age says
    // nothing, and would sail past any staleness threshold a caller compares
    // against.
    expect(stampSnapshotFreshness({ ts: NOW + 60 }, { now: NOW }).snapshot_age_ms).toBe(0);
  });

  it.each([
    ["absent", undefined],
    ["zero, the not-set default rather than 1970", 0],
    ["negative", -1],
    ["a string", "1700000000"],
    ["null", null],
    ["NaN", Number.NaN],
    ["Infinity", Number.POSITIVE_INFINITY],
  ])("reports an unknown age when the timestamp is %s", (_label, ts) => {
    // Unknown, not zero: zero would claim the snapshot had just arrived.
    expect(stampSnapshotFreshness({ ts }, { now: NOW }).snapshot_age_ms).toBeNull();
  });

  it("leaves the screen it was handed alone", () => {
    const stamped = stampSnapshotFreshness({ type: "snapshot", screen: "hi", ts: 1 }, { now: NOW });
    expect(stamped).toMatchObject({ type: "snapshot", screen: "hi" });
  });
});

describe("asking for a new screen", () => {
  /** A server whose worker answers a request for a screen with `answer`, and what it was asked. */
  function served(answer?: string, options: Parameters<typeof serve>[2] = {}) {
    const server = serve(undefined, undefined, options);
    const asked: string[] = [];
    server.hub.registerWorker(
      "s1",
      {
        sendText: async (text) => {
          asked.push(text);
          if (answer !== undefined) {
            await server.hub.commitSnapshotEvent("s1", { type: "snapshot", screen: answer, ts: NOW + 1 });
          }
        },
      },
      "open",
    );
    return { server, asked };
  }

  it("is not done unless it is asked for", async () => {
    const { server, asked } = served("new");
    await server.hub.commitSnapshotEvent("s1", { type: "snapshot", screen: "old", ts: NOW - 2 });
    const { body } = await ask(server, "GET", SNAPSHOT);
    expect(body).toMatchObject({
      screen: "old",
      snapshot_age_ms: 2000,
      snapshot_source: "cache",
      snapshot_requested: false,
    });
    expect(asked).toEqual([]);
  });

  it("brings one", async () => {
    const { server, asked } = served("new");
    const { body } = await ask(server, "GET", `${SNAPSHOT}?wait_ms=10000`);
    expect(body).toMatchObject({ screen: "new", snapshot_source: "fresh", snapshot_requested: true });
    expect(asked.length).toBe(1);
  });

  it("says so when none came", async () => {
    const { server } = served();
    await server.hub.commitSnapshotEvent("s1", { type: "snapshot", screen: "old", ts: NOW - 2 });
    const { body } = await ask(server, "GET", `${SNAPSHOT}?wait_ms=1`);
    expect(body).toMatchObject({ screen: "old", snapshot_source: "cache", snapshot_requested: true });
    expect(await ask(serve(), "GET", `${SNAPSHOT}?wait_ms=1`)).toEqual({ status: 200, body: null });
  });

  it("shows no more than the live screen would", async () => {
    const { server } = served("a SECRET", {
      outputPolicy: async ({ role }) => (role === "viewer" ? [{ pattern: "SECRET", replacement: "[hidden]" }] : []),
    });
    const { body } = await ask(server, "GET", `${SNAPSHOT}?wait_ms=1000`, undefined, VIEWER);
    expect(body).toMatchObject({ screen: "a [hidden]", snapshot_source: "fresh" });
    expect((await ask(server, "GET", SNAPSHOT)).body.screen).toBe("a SECRET");
  });

  it.each(["-1", "10001", "soon"])("does not take %s as a time to wait", async (wait) => {
    expect((await ask(serve(), "GET", `${SNAPSHOT}?wait_ms=${wait}`)).status).toBe(422);
  });
});
