//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeRegistry } from "../testing/cf-durable-object.ts";
import { ENV, request, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { handleRequest, type WorkerEnv } from "./index.ts";

const START = 1_800_000_000;

let kv: FakeRegistry;
let env: WorkerEnv;

beforeEach(async () => {
  await stubWorkerd();
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
  kv = new FakeRegistry();
  env = { ...ENV, SESSION_REGISTRY: kv };
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

type Answer = [number, Record<string, unknown>];

async function as(subject: string, method: string, path = "", body?: unknown, role = "operator"): Promise<Answer> {
  const token = await tokenFor(subject, [role]);
  const response = await handleRequest(request(`/api/profiles${path}`, { method, token, body }), env);
  return [response.status, (await response.json()) as Record<string, unknown>];
}

/** Put a profile there. */
function put(id: string, fields: Record<string, unknown>): void {
  kv.entries.set(`profile:${id}`, JSON.stringify({ profile_id: id, owner: "ann", visibility: "private", ...fields }));
}

const DEFAULTS = {
  owner: "ann",
  tenant_id: null,
  name: "Unnamed",
  connector_type: "ssh",
  host: null,
  port: null,
  username: null,
  tags: [],
  input_mode: "open",
  recording_enabled: false,
  visibility: "private",
  created_at: START,
  updated_at: START,
};

describe("a new profile", () => {
  it("is its maker's", async () => {
    const [status, profile] = await as("ann", "POST", "", {});
    const id = profile.profile_id as string;
    expect(id).toMatch(/^profile-[0-9a-f]{12}$/);
    expect([status, profile]).toEqual([200, { profile_id: id, ...DEFAULTS }]);
    expect(JSON.parse(kv.entries.get(`profile:${id}`) as string)).toEqual(profile);
    expect(await as("ann", "GET", `/${id}`)).toEqual([200, profile]);
  });

  it("is as it was asked for, and nothing else of it is kept", async () => {
    const asked = {
      name: "box",
      connector_type: "telnet",
      host: "box.example.test",
      port: 0,
      username: "root",
      tags: ["a"],
      input_mode: "hijack",
      recording_enabled: true,
      visibility: "shared",
    };
    const secret = { password: "x", owner: "bob", profile_id: "p" }; // pragma: allowlist secret
    const [, profile] = await as("ann", "POST", "", { ...asked, ...secret });
    expect(profile).toEqual({ ...DEFAULTS, ...asked, profile_id: expect.stringMatching(/^profile-/) });
  });

  it("is a plain one when nothing is sent", async () => {
    expect((await as("ann", "POST", "", " "))[1]).toMatchObject(DEFAULTS);
  });

  it.each([
    [[], "request body must be a JSON object"],
    ['"text"', "request body must be a JSON object"],
    ["{", "request body must be a JSON object"],
    [{ name: 1 }, "name must be a string"],
    [{ port: "22" }, "port must be a port number"],
    [{ port: -1 }, "port must be a port number"],
    [{ port: 65_536 }, "port must be a port number"],
    [{ port: 1.5 }, "port must be a port number"],
    [{ tags: [1] }, "tags must be a list of strings"],
    [{ recording_enabled: 1 }, "recording_enabled must be true or false"],
    [{ connector_type: "rlogin" }, "invalid connector_type: rlogin"],
  ])("is not %o", async (body, detail) => {
    expect(await as("ann", "POST", "", body)).toEqual([422, { detail }]);
    expect(kv.entries.size).toBe(0);
  });

  it.each(["ssh", "telnet", "websocket", "ushell", "shell"])("may be for %s", async (connector_type) => {
    expect((await as("ann", "POST", "", { connector_type, port: 65_535 }, "admin"))[1]).toMatchObject({
      connector_type,
    });
  });
});

describe("a profile", () => {
  beforeEach(() => {
    put("own", { name: "mine" });
    put("shared", { owner: "bob", visibility: "shared", name: "ours" });
    put("private", { owner: "bob", name: "his" });
  });

  const unknown = (id: string): Answer => [404, { detail: `unknown profile: ${id}` }];
  const refused: Answer = [403, { detail: "insufficient privileges" }];

  it("is seen by its owner, and by everybody when it is shared", async () => {
    const [, listed] = await as("ann", "GET");
    expect((listed as unknown as Array<{ name: string }>).map(({ name }) => name).sort()).toEqual(["mine", "ours"]);
    expect((await as("ann", "GET", "/shared"))[1]).toMatchObject({ name: "ours" });
    expect(await as("ann", "GET", "/private")).toEqual(refused);
    expect((await as("root", "GET", "/private", undefined, "admin"))[0]).toBe(200);
    expect(await as("ann", "GET", "/none")).toEqual(unknown("none"));
  });

  it("is stepped over in a list when it cannot be read", async () => {
    kv.entries.set("profile:bad", "{");
    kv.entries.set("profile:null", "null");
    kv.entries.set("profile:number", "5");
    kv.entries.set("profile:empty", "");
    expect((await as("ann", "GET"))[1]).toHaveLength(2);
    expect(await as("ann", "GET", "/bad")).toEqual(unknown("bad"));
    expect(await as("ann", "GET", "/null")).toEqual(unknown("null"));
    expect(await as("ann", "GET", "/number")).toEqual(unknown("number"));
  });

  it("is changed by its owner, in what may be changed", async () => {
    vi.advanceTimersByTime(1000);
    const [status, profile] = await as("ann", "PUT", "/own", {
      name: "new",
      host: null,
      owner: "bob",
      connector_type: "telnet",
    });
    expect([status, profile]).toEqual([
      200,
      { profile_id: "own", owner: "ann", visibility: "private", name: "new", host: null, updated_at: START + 1 },
    ]);
    expect((await as("ann", "GET", "/own"))[1]).toEqual(profile);
    expect(await as("ann", "PUT", "/own", { port: "x" })).toEqual([422, { detail: "port must be a port number" }]);
    expect(await as("ann", "PUT", "/shared", { name: "x" })).toEqual(refused);
    expect(await as("ann", "PUT", "/none", {})).toEqual(unknown("none"));
  });

  it("is taken away by its owner", async () => {
    expect(await as("ann", "DELETE", "/shared")).toEqual(refused);
    expect(await as("ann", "DELETE", "/own")).toEqual([200, { ok: true }]);
    expect(await as("ann", "DELETE", "/own")).toEqual(unknown("own"));
    expect(kv.entries.size).toBe(2);
  });

  it("makes a session of whoever connects by it, without a password", async () => {
    put("shared", {
      owner: "bob",
      visibility: "shared",
      name: "ours",
      connector_type: "ssh",
      host: "box.example.test",
      port: 22,
      username: "root",
      tags: ["a"],
      input_mode: "hijack",
      recording_enabled: true,
    });
    const [status, made] = await as("ann", "POST", "/shared/connect", { password: "x" }); // pragma: allowlist secret
    const id = made.session_id as string;
    expect(id).toMatch(/^connect-[0-9a-f]{12}$/);
    const entry = {
      session_id: id,
      display_name: "ours",
      created_at: START,
      connector_type: "ssh",
      connector_config: { host: "box.example.test", port: 22, username: "root" },
      lifecycle_state: "waiting",
      input_mode: "hijack",
      connected: false,
      auto_start: false,
      tags: ["a"],
      recording_enabled: true,
      recording_available: false,
      owner: "ann",
      tenant_id: null,
      visibility: "private",
      last_error: null,
    };
    expect([status, made]).toEqual([200, { ...entry, url: `/app/session/${id}` }]);
    expect(kv.session(id)).toEqual({ ...entry, hijacked: false });
  });

  it("makes a session out of what little there is of it", async () => {
    const [, made] = await as("ann", "POST", "/own/connect");
    expect(made).toMatchObject({
      display_name: "mine",
      connector_type: "shell",
      connector_config: {},
      input_mode: "open",
      tags: [],
      recording_enabled: false,
    });
    put("own", { connector_type: "ushell", host: null, port: null, username: "" });
    const [, ushell] = await as("ann", "POST", "/own/connect", undefined, "admin");
    expect(ushell.session_id).toMatch(/^ushell-/);
    expect(ushell.display_name).toBe(ushell.session_id);
    expect(ushell.connector_config).toEqual({});
    expect(await as("ann", "POST", "/private/connect")).toEqual(refused);
    expect(await as("ann", "POST", "/none/connect")).toEqual(unknown("none"));
  });
});

describe("a registry that is down", () => {
  it("is not taken for one without the profile", async () => {
    const log = vi.spyOn(console, "error").mockImplementation(() => undefined);
    kv.broken = true;
    expect(await as("ann", "GET", "/own")).toEqual([500, { error: "internal error" }]);
    expect(log).toHaveBeenCalledWith(expect.stringContaining("worker_request_failed"));
  });
});

describe("without a registry", () => {
  it.each([
    ["GET", ""],
    ["POST", ""],
    ["GET", "/own"],
    ["PUT", "/own"],
    ["DELETE", "/own"],
    ["POST", "/own/connect"],
  ])("there are no profiles: %s %s", async (method, path) => {
    env = { ...ENV };
    expect(await as("ann", method, path)).toEqual([500, { error: "SESSION_REGISTRY not configured" }]);
  });
});

describe("a stranger", () => {
  it("is told nothing", async () => {
    expect((await handleRequest(request("/api/profiles"), env)).status).toBe(401);
  });
});
