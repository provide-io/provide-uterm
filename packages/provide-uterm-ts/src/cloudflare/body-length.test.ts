//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A body that is too long is refused by every route that reads one, and not taken for one that says nothing. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { as, Edge } from "../testing/cf-edge.ts";
import { hosted, stubWorkerd } from "../testing/cf-session.ts";
import { MAX_BODY_BYTES } from "./index.ts";

beforeEach(stubWorkerd);
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** An object that is so many bytes long. */
const ofLength = (bytes: number): string => `{"more":"${"x".repeat(bytes - '{"more":""}'.length)}"}`;

describe("a body that is longer than what is read", () => {
  it.each([
    ["POST", "/api/connect", "error"],
    ["POST", "/api/tunnels", "error"],
    ["DELETE", "/api/sessions", "error"],
    ["POST", "/api/pam-events", "error"],
    ["POST", "/api/profiles", "detail"],
    ["PUT", "/api/profiles/p1", "detail"],
    ["POST", "/api/profiles/p1/connect", "detail"],
  ])("is refused by the Worker: %s %s", async (method, path, said) => {
    const edge = new Edge();
    edge.kv.entries.set(
      "profile:p1",
      JSON.stringify({ profile_id: "p1", owner: "someone", connector_type: "ssh", visibility: "private" }),
    );
    const before = new Map(edge.kv.entries);
    const admin = await as("admin");
    expect(await edge.told(path, { ...admin, method, body: ofLength(MAX_BODY_BYTES + 1) })).toEqual([
      413,
      { [said]: "request body too large" },
    ]);
    expect(edge.kv.entries).toEqual(before);
    expect(edge.asked).toEqual([]);
    expect((await edge.ask(path, { ...admin, method, body: ofLength(MAX_BODY_BYTES) })).status).not.toBe(413);
  });

  it.each([
    ["POST", "/worker/s1/hijack/acquire"],
    ["POST", "/worker/s1/hijack/6d2f8a34-0a3c-4c55-9b0c-3f1f3a2c7e11/heartbeat"],
    ["POST", "/worker/s1/hijack/6d2f8a34-0a3c-4c55-9b0c-3f1f3a2c7e11/send"],
    ["POST", "/worker/s1/input_mode"],
    ["POST", "/api/sessions/s1/mode"],
    ["PATCH", "/api/sessions/s1"],
    ["POST", "/api/sessions/s1/annotate"],
    ["POST", "/api/sessions/s1/webhooks"],
  ])("is refused by the session's object: %s %s", async (method, path) => {
    const { app, worker } = await hosted();
    const admin = await as("admin");
    const response = await app.ask(path, { ...admin, method, body: ofLength(MAX_BODY_BYTES + 1) });
    expect([response.status, await response.json()]).toEqual([413, { error: "request body too large" }]);
    expect(worker.take()).toEqual([]);
    expect((await app.ask(path, { ...admin, method, body: ofLength(MAX_BODY_BYTES) })).status).not.toBe(413);
  });

  it("is not looked at for somebody who may not ask that", async () => {
    const { app } = await hosted();
    const asked = { ...(await as("viewer")), method: "POST", body: ofLength(MAX_BODY_BYTES + 1) };
    expect((await app.ask("/worker/s1/hijack/acquire", asked)).status).toBe(403);
  });
});
