//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeRegistry } from "../testing/cf-durable-object.ts";
import { ENV, request, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { handleRequest, MAX_BODY_BYTES, type WorkerEnv } from "./index.ts";

const START = 1_800_000_000;

let kv: FakeRegistry;
let env: WorkerEnv;

beforeEach(async () => {
  await stubWorkerd();
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
  kv = new FakeRegistry();
  env = {
    ...ENV,
    SESSION_REGISTRY: kv,
    SESSION_RUNTIME: { idFromName: (name) => name, get: () => ({ fetch: async () => Response.json({ ok: true }) }) },
  };
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function report(body: unknown, role = "operator"): Promise<[number, Record<string, unknown>]> {
  const token = await tokenFor("relay", [role]);
  const response = await handleRequest(request("/api/pam-events", { method: "POST", token, body }), env);
  return [response.status, (await response.json()) as Record<string, unknown>];
}

const LOGIN = { event: "open", username: "alice", tty: "/dev/pts/3", pid: 12_345, mode: "capture" };

describe("a login on another host", () => {
  it("is shown as a session until it ends", async () => {
    expect(await report(LOGIN)).toEqual([200, { ok: true, session_id: "pam-alice-3", action: "created" }]);
    expect(kv.session("pam-alice-3")).toEqual({
      session_id: "pam-alice-3",
      display_name: "alice (/dev/pts/3)",
      created_at: START,
      connector_type: "shell",
      lifecycle_state: "running",
      input_mode: "open",
      connected: true,
      auto_start: false,
      tags: ["pam", "capture", "alice"],
      recording_enabled: false,
      recording_available: false,
      owner: "alice",
      tenant_id: null,
      visibility: "operator",
      last_error: null,
      hijacked: false,
    });
    expect(await report({ ...LOGIN, event: "close" })).toEqual([
      200,
      { ok: true, session_id: "pam-alice-3", action: "deleted" },
    ]);
    expect(kv.entries.size).toBe(0);
  });

  it.each([
    [undefined, "tty", "alice (pam)"],
    ["", "tty", "alice (pam)"],
    ["/dev/", "tty", "alice (/dev/)"],
    ["ssh", "ssh", "alice (ssh)"],
    ["/dev/..tty_1!2..", "tty-1-2", "alice (/dev/..tty_1!2..)"],
  ])("is called after its terminal %s", async (tty, slug, shown) => {
    await report({ event: "open", username: "alice", tty });
    expect(kv.session(`pam-alice-${slug}`)).toMatchObject({ display_name: shown, tags: ["pam", "notify", "alice"] });
  });

  it("is taken note of without a registry", async () => {
    env = { ...ENV };
    expect((await report(LOGIN))[1]).toMatchObject({ action: "created" });
    expect((await report({ ...LOGIN, event: "close" }))[1]).toMatchObject({ action: "deleted" });
  });

  it.each([
    ["{", 400, { error: "invalid_json" }],
    [[], 422, { error: "request body must be a JSON object" }],
    [{ ...LOGIN, username: 1 }, 422, { error: "username must be a string" }],
    [{ ...LOGIN, tty: [] }, 422, { error: "tty must be a string" }],
    [{ ...LOGIN, event: "reopen" }, 422, { error: "unknown_event", event: "reopen" }],
    [{}, 422, { error: "unknown_event", event: "" }],
    [{ event: "open" }, 422, { error: "missing_username" }],
    [{ event: "open", username: "" }, 422, { error: "missing_username" }],
  ])("is not %o", async (body, status, refusal) => {
    expect(await report(body)).toEqual([status, refusal]);
    expect(kv.entries.size).toBe(0);
  });

  it("is not read when more is said of it than a login takes", async () => {
    const body = { ...LOGIN, mode: "x".repeat(MAX_BODY_BYTES) };
    expect(await report(body)).toEqual([413, { error: "request body too large" }]);
  });

  it("is not for everybody to report", async () => {
    expect(await report(LOGIN, "viewer")).toEqual([403, { error: "forbidden" }]);
    expect((await report(LOGIN, "admin"))[0]).toBe(200);
    expect((await handleRequest(request("/api/pam-events", { method: "POST", body: LOGIN }), env)).status).toBe(401);
  });
});
