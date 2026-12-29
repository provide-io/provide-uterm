//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Sessions over HTTP: who may do what to which, and what a request that makes no sense is told. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import type { SessionLifecycle } from "../bridge/index.ts";
import type { InputMode } from "../hub/index.ts";
import type { Logger } from "../telemetry/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { ADMIN, ask, bearer, NOW, OPERATOR, serve, VIEWER } from "../testing/served.ts";
import { built } from "../testing/sharing.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import { matchesShape } from "./route-binding.ts";

const { owner_changes: OWNER_CHANGES } = loadGolden<{
  owner_changes: { body: Record<string, unknown>; status: number; records: Record<string, unknown>[] }[];
}>("reports_golden.json");
const BULK = loadGolden<{
  sessions: { session_id: string; state: SessionLifecycle; stopped_ago_s: number | null }[];
  cases: {
    name: string;
    body: string;
    status: number;
    deleted: number | null;
    detail: string | null;
    left: string[];
  }[];
}>("bulkdelete_golden.json");
const { unusable: UNUSABLE, mode_changes: MODE_CHANGES } = loadGolden<{
  unusable: {
    name: string;
    method: string;
    path: string;
    body: string | null;
    status: number;
    detail: string | null;
    sessions: string[];
  }[];
  mode_changes: {
    method: string;
    path: string;
    before: InputMode;
    body: unknown;
    hijacked: boolean;
    session: InputMode;
    hub: InputMode;
    still_hijacked: boolean;
  }[];
}>("security_requests_golden.json");

/** The routes of the API keys are tested beside them. */
const isServed = ({ method, path }: { method: string; path: string }) =>
  path !== "/api/keys" &&
  serve().app.routes.some((one) => one.method === method && matchesShape(path.split("?")[0] as string, one.template));

const S1 = "/api/sessions/s1";
const ids = async (server: BootstrappedServer) =>
  (await ask(server, "GET", "/api/sessions?sort=session_id&order=asc")).body.map(
    (one: { session_id: string }) => one.session_id,
  );

describe("the list of the sessions", () => {
  const list = async (query: string) => {
    const session = (session_id: string, day: number, more: object = {}) => ({
      session_id,
      created_at: `2020-01-0${day}T00:00:00Z`,
      ...more,
    });
    const server = serve([
      session("a", 2, { tags: ["red"], display_name: "Zulu" }),
      session("b", 3, { visibility: "operator", display_name: "Yankee" }),
      session("c", 1, { connector_type: "telnet", display_name: "X-ray", tags: ["blue", "red"] }),
    ]);
    const { status, body } = await ask(server, "GET", `/api/sessions${query}`);
    return status === 200 ? body.map((one: { session_id: string }) => one.session_id).join("") : [status, body.detail];
  };

  it.each([
    ["", "bac"],
    ["?order=asc", "cab"],
    ["?sort=display_name", "abc"],
    ["?sort=session_id&order=asc", "abc"],
    ["?sort=&order=", "bac"],
    ["?tag=red", "ac"],
    ["?tag=blue&tag=red", "ac"],
    ["?connector_type=telnet", "c"],
    ["?connector_type=", "bac"],
    ["?visibility=operator", "b"],
    ["?state=running", ""],
    ["?q=YAN", "b"],
    ["?limit=1", "b"],
    ["?limit=1&limit=+2.0", "ba"],
    ["?limit=200&offset=1", "ac"],
    [`?q=${"%F0%9F%98%80".repeat(200)}`, ""],
  ])("is narrowed, put in order and cut: %s", async (query, expected) => {
    expect(await list(query)).toBe(expected);
  });

  it("is of fifty at most, if nothing else is said", async () => {
    const server = serve(Array.from({ length: 51 }, (_none, at) => ({ session_id: `n${at}` })));
    expect((await ask(server, "GET", "/api/sessions")).body).toHaveLength(50);
  });

  it("is refused with all that is wrong with the question", async () => {
    const number = "Input should be a valid integer, unable to parse string as an integer";
    const limit = (type: string, msg: string, input: string, ctx?: object) => [
      422,
      [{ type, loc: ["query", "limit"], msg, input, ...(ctx && { ctx }) }],
    ];
    expect(await list("?limit=201")).toEqual(
      limit("less_than_equal", "Input should be less than or equal to 200", "201", { le: 200 }),
    );
    expect(await list("?limit=0")).toEqual(
      limit("greater_than_equal", "Input should be greater than or equal to 1", "0", { ge: 1 }),
    );
    expect(await list("?limit=")).toEqual(limit("int_parsing", number, ""));
    expect(await list(`?limit=1e1&offset=-1&q=${"x".repeat(201)}`)).toMatchObject([
      422,
      [
        { type: "string_too_long", loc: ["query", "q"], ctx: { max_length: 200 } },
        { type: "int_parsing", loc: ["query", "limit"], msg: number },
        { type: "greater_than_equal", loc: ["query", "offset"], ctx: { ge: 0 } },
      ],
    ]);
  });
});

it("a server that is put away removes no session any more", async () => {
  const { server, app } = built(() => serve());
  const closed = vi.spyOn(app.sessions, "close");
  const stop = await server.app.start();
  expect(closed).not.toHaveBeenCalled();
  await stop();
  expect(closed).toHaveBeenCalledTimes(1);
});

describe("a request nobody can make sense of", () => {
  it.each(UNUSABLE.filter(isServed))("is told why: $name", async ({ method, path, body, status, detail, sessions }) => {
    const directory = mkdtempSync(join(tmpdir(), "uterm-profiles-"));
    onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
    const server = serve(undefined, { profiles: { directory } });
    server.registry.setState("s1", { stopped_at: NOW - 3600 });
    const group = (await ask(server, "POST", "/api/fanout/groups", { name: "g", worker_ids: ["s1"] })).body.group_id;
    const answer = await ask(server, method, path.replace("{group}", group), body ?? undefined);
    expect([answer.status, answer.body?.detail ?? null]).toEqual([status, detail]);
    expect(await ids(server)).toEqual(sessions);
  });

  it.each([
    ["POST", "/api/sessions"],
    ["DELETE", "/api/sessions"],
    ["PATCH", S1],
    ["POST", `${S1}/mode`],
    ["POST", `${S1}/annotate`],
  ])("is told that it carries no object: %s %s", async (method, path) => {
    const server = serve();
    for (const body of ["", "[]", "null", "7", "{"]) {
      const answer = await ask(server, method, path, body);
      expect(answer).toEqual({ status: 422, body: { detail: "request body must be a JSON object" } });
    }
  });

  it.each(["GET", "PATCH", "DELETE"])("is told that its path is none: %s", async (method) => {
    const answer = await ask(serve(), method, "/api/sessions/a%20b", method === "GET" ? undefined : {});
    expect(answer).toEqual({ status: 422, body: { detail: "invalid route path parameters" } });
  });

  it("may quote what Python writes for a number that is none", async () => {
    const server = serve();
    const config =
      '{"session_id": "s2", "display_name": "NaN \\"Infinity\\"", "connector_config": {"cols": -Infinity}}';
    expect((await ask(server, "POST", "/api/sessions", config)).status).toBe(200);
    expect(server.registry.definition("s2")).toMatchObject({
      display_name: 'NaN "Infinity"',
      connector_config: { cols: Number.NEGATIVE_INFINITY },
    });
  });
});

describe("a change of input mode", () => {
  it.each(MODE_CHANGES)("$method from $before to $session, held: $hijacked", async (row) => {
    const server = serve([{ session_id: "s1", input_mode: row.before }]);
    await server.runtimes.start("s1");
    if (row.hijacked) {
      // The hub only lets a session that is not open be held.
      await server.hub.setInputMode("s1", "hijack");
      expect((await ask(server, "POST", "/worker/s1/hijack/acquire", {})).status).toBe(200);
      const state = server.hub.registry.get("s1");
      if (state !== undefined) {
        state.inputMode = row.before;
      }
    }
    const answer = await ask(server, row.method, row.path, row.body);
    expect(answer.body).toMatchObject({ session_id: "s1", input_mode: row.session });
    const state = server.hub.registry.get("s1");
    expect(state?.inputMode).toBe(row.hub);
    expect(state?.hijackSession !== undefined).toBe(row.still_hijacked);
    await server.runtimes.stopAll();
  });
});

describe("who may", () => {
  const SESSIONS = [
    { session_id: "public", visibility: "public" },
    { session_id: "operator", visibility: "operator" },
    { session_id: "private", visibility: "private" },
    { session_id: "olgas", visibility: "private", owner: "olga" },
  ];

  /** What a caller gets from a request on each of the four. */
  async function statuses(headers: Record<string, string>, method: string, path: string, body?: unknown) {
    const answers = [];
    for (const { session_id } of SESSIONS) {
      const server = serve(SESSIONS);
      answers.push((await ask(server, method, `/api/sessions/${session_id}${path}`, body, headers)).status);
      await server.runtimes.stopAll();
    }
    return answers;
  }

  it.each([
    ["PATCH", "", {}],
    ["DELETE", "", undefined],
    ["POST", "/connect", undefined],
    ["POST", "/disconnect", undefined],
    ["POST", "/restart", undefined],
    ["POST", "/clear", undefined],
    ["POST", "/mode", { input_mode: "open" }],
    ["POST", "/annotate", { label: "x" }],
  ])("change a session: %s %s", async (method, path, body) => {
    expect(await statuses(ADMIN, method, path, body)).toEqual([200, 200, 200, 200]);
    // An operator's own are theirs to change, and only an admin removes any.
    const own = method === "DELETE" ? 403 : 200;
    expect(await statuses(OPERATOR, method, path, body)).toEqual([403, 403, 403, own]);
    expect(await statuses(VIEWER, method, path, body)).toEqual([403, 403, 403, 403]);
    const missing = await ask(serve(), method, `/api/sessions/none${path}`, body, VIEWER);
    expect(missing).toEqual({ status: 404, body: { detail: "unknown session: none" } });
  });

  it.each([
    ["GET", ""],
    ["GET", "/snapshot"],
    ["POST", "/analyze"],
  ])("read a session: %s %s", async (method, path) => {
    expect(await statuses(VIEWER, method, path)).toEqual([200, 403, 403, 403]);
    expect(await statuses(OPERATOR, method, path)).toEqual([200, 200, 403, 200]);
    expect((await ask(serve(), method, `/api/sessions/none${path}`)).status).toBe(404);
  });

  it("make one, and whose it is then", async () => {
    const server = serve([]);
    const make = (body: unknown, headers: Record<string, string>) =>
      ask(server, "POST", "/api/sessions", body, headers);
    expect(await make({ session_id: "v" }, VIEWER)).toEqual({
      status: 403,
      body: { detail: "insufficient privileges" },
    });
    expect(await make({ session_id: "o", owner: "root" }, OPERATOR)).toEqual({
      status: 403,
      body: { detail: "owner must match authenticated subject" },
    });
    expect((await make({ session_id: "a" }, OPERATOR)).body.owner).toBe("olga");
    expect((await make({ session_id: "b", owner: "olga" }, OPERATOR)).body.owner).toBe("olga");
    expect((await make({ session_id: "c", owner: null }, OPERATOR)).body.owner).toBe("olga");
    expect((await make({ session_id: "d" }, ADMIN)).body.owner).toBeNull();
    expect((await make({ session_id: "e", owner: "olga" }, ADMIN)).body.owner).toBe("olga");
    expect(await ids(server)).toEqual(["a", "b", "c", "d", "e"]);
  });

  it("give one to somebody else", async () => {
    const server = serve([{ session_id: "s1", owner: "olga" }]);
    expect(await ask(server, "PATCH", S1, { owner: "eve" }, OPERATOR)).toEqual({
      status: 403,
      body: { detail: "admin privileges required to reassign owner" },
    });
    expect((await ask(server, "PATCH", S1, { owner: "eve" })).body.owner).toBe("eve");
    expect((await ask(server, "PATCH", S1, { owner: null })).body.owner).toBeNull();
  });

  it("remove many", async () => {
    const answer = await ask(serve(), "DELETE", "/api/sessions", {}, OPERATOR);
    expect(answer).toEqual({ status: 403, body: { detail: "admin privileges required for bulk delete" } });
  });

  it("disconnect a worker", async () => {
    const server = serve();
    const path = "/worker/s1/disconnect_worker";
    expect(await ask(server, "POST", path, undefined, OPERATOR)).toEqual({
      status: 403,
      body: { detail: "admin role required" },
    });
    expect(await ask(server, "POST", path)).toEqual({ status: 404, body: { error: "No worker connected." } });
    expect((await ask(server, "POST", "/worker/a%20b/disconnect_worker")).status).toBe(422);
    await server.runtimes.start("s1");
    expect(await ask(server, "POST", path)).toEqual({ status: 200, body: { ok: true, worker_id: "s1" } });
    expect(server.registry.status("s1")?.connected).toBe(false);
    await expect.poll(() => server.registry.status("s1")?.connected, { interval: 5 }).toBe(true);
    await server.runtimes.stopAll();
  });
});

describe("a session's life", () => {
  it("begins, is changed, stopped, begun again and ended", async () => {
    const server = serve([]);
    const made = await ask(server, "POST", "/api/sessions", {
      session_id: "s1",
      display_name: "one",
      auto_start: true,
      tags: ["a"],
      visibility: "operator",
      recording_enabled: false,
    });
    expect(made).toMatchObject({
      status: 200,
      body: {
        session_id: "s1",
        display_name: "one",
        connector_type: "shell",
        lifecycle_state: "starting",
        input_mode: "open",
        tags: ["a"],
        visibility: "operator",
        recording_enabled: false,
        created_at: "2023-11-14T22:13:20.000Z",
      },
    });
    const becomes = (state: string) =>
      expect.poll(async () => (await ask(server, "GET", S1)).body.lifecycle_state, { interval: 1 }).toBe(state);
    await becomes("running");
    expect((await ask(server, "POST", `${S1}/analyze`)).body).toEqual({
      session_id: "s1",
      analysis: expect.stringContaining("shell"),
    });
    expect((await ask(server, "POST", `${S1}/clear`)).body.lifecycle_state).toBe("running");

    expect((await ask(server, "PATCH", S1, { display_name: "two", tags: [], auto_start: 0 })).body).toMatchObject({
      display_name: "two",
      tags: [],
      auto_start: false,
    });
    // A setting its connector cannot take as it runs waits for the next start.
    expect((await ask(server, "PATCH", S1, { connector_config: {} })).body.config_pending_restart).toBe(true);
    expect((await ask(server, "PATCH", S1, { session_id: "s9" })).body.config_pending_restart).toBe(true);
    expect((await ask(server, "POST", `${S1}/restart`)).body).toMatchObject({
      lifecycle_state: "starting",
      config_pending_restart: false,
    });
    await becomes("running");

    expect((await ask(server, "POST", `${S1}/disconnect`)).body).toMatchObject({
      lifecycle_state: "stopped",
      connected: false,
      stopped_at: NOW,
    });
    expect((await ask(server, "POST", `${S1}/analyze`)).body.analysis).toBe("connector offline");
    expect((await ask(server, "POST", `${S1}/connect`)).body).toMatchObject({
      lifecycle_state: "starting",
      stopped_at: null,
    });
    await becomes("running");
    expect(await ask(server, "DELETE", S1)).toEqual({ status: 200, body: { ok: true } });
    expect((await ask(server, "GET", S1)).status).toBe(404);
    expect(server.hub.registry.get("s1")).toBeUndefined();
  });

  it("needs a name of its own, and room", async () => {
    const server = serve([{ session_id: "s1" }], { server: { max_sessions: 2 } });
    const make = async (session_id: string) => await ask(server, "POST", "/api/sessions", { session_id });
    expect(await make("s1")).toEqual({ status: 409, body: { detail: "session already exists: s1" } });
    expect((await make("s2")).status).toBe(200);
    expect(await make("s3")).toEqual({ status: 409, body: { detail: "session limit reached: max_sessions=2" } });
  });

  it("runs what there is to run", async () => {
    const answer = await ask(serve(), "POST", "/api/sessions", { session_id: "s2", connector_type: "teapot" });
    expect(answer.status).toBe(422);
    expect(answer.body.detail).toMatch(
      /^connector_type must be one of \['.+', 'telnet', 'ushell', 'websocket'\], got: 'teapot'$/,
    );
  });

  it("may end while it is being changed", async () => {
    const server = serve();
    const update = vi.spyOn(server.runtimes, "setMode");
    update.mockImplementation(async () => server.registry.remove("s1"));
    expect(await ask(server, "PATCH", S1, { input_mode: "hijack" })).toEqual({
      status: 404,
      body: { detail: "unknown session: s1" },
    });
  });

  it("does not hide a fault behind a refusal", async () => {
    const server = serve();
    vi.spyOn(server.runtimes, "clear").mockRejectedValue(new TypeError("fault"));
    await expect(ask(server, "POST", `${S1}/clear`)).rejects.toThrow("fault");
  });

  it("may not point anywhere", async () => {
    const server = serve();
    const at = (host: string) => ({ session_id: "s2", connector_type: "telnet", connector_config: { host } });
    const refused = { status: 422, body: { detail: expect.stringContaining("metadata") } };
    expect(await ask(server, "POST", "/api/sessions", at("169.254.169.254"))).toEqual(refused);
    expect((await ask(server, "POST", "/api/sessions", at("127.0.0.1"))).status).toBe(200);
    const change = { connector_config: { host: "169.254.169.254" } };
    expect(await ask(server, "PATCH", "/api/sessions/s2", change)).toEqual(refused);
    expect(server.registry.definition("s2")?.connector_config).toEqual({ host: "127.0.0.1" });
  });
});

describe("removing many", () => {
  it.each(BULK.cases)("answers $status for $name", async ({ body, status, deleted, detail, left }) => {
    const server = serve(BULK.sessions.map(({ session_id }) => ({ session_id })));
    for (const { session_id, state, stopped_ago_s: ago } of BULK.sessions) {
      server.registry.setState(session_id, { lifecycle_state: state, stopped_at: ago === null ? null : NOW - ago });
    }
    const answer = await ask(server, "DELETE", "/api/sessions", body);
    expect(answer.status).toBe(status);
    expect(answer.body).toEqual(status === 200 ? { deleted } : { detail: detail ?? expect.any(String) });
    expect((await ids(server)).toSorted()).toEqual(left.toSorted());
  });

  it("takes one that stopped just as long ago as was said", async () => {
    const server = serve([{ session_id: "s1" }, { session_id: "s2" }]);
    server.registry.setState("s1", { lifecycle_state: "stopped", stopped_at: NOW - 60 });
    server.registry.setState("s2", { lifecycle_state: "stopped", stopped_at: NOW - 59 });
    const answer = await ask(server, "DELETE", "/api/sessions", { filter: { older_than_s: 60 } });
    expect([answer.body, await ids(server)]).toEqual([{ deleted: 1 }, ["s2"]]);
  });
});

describe("the mode of a session", () => {
  it.each([[{}], [{ input_mode: null }], [{ input_mode: 5 }], [{ input_mode: "shared" }]])(
    "is not %j",
    async (body) => {
      const server = serve();
      expect(await ask(server, "POST", `${S1}/mode`, body)).toEqual({
        status: 422,
        body: { detail: "input_mode must be 'open' or 'hijack'" },
      });
      expect(server.registry.status("s1")?.input_mode).toBe("open");
    },
  );
});

describe("a note about a session", () => {
  it("is recorded, seen by whoever watches, and kept without its secrets", async () => {
    const said: Record<string, unknown>[] = [];
    const quiet = () => undefined;
    const logger: Logger = {
      trace: quiet,
      debug: quiet,
      warn: quiet,
      error: quiet,
      info: (fields) => void said.push(fields),
      child: () => logger,
    };
    const directory = mkdtempSync(join(tmpdir(), "uterm-notes-"));
    onTestFinished(() => rmSync(directory, { recursive: true }));
    const server = serve([{ session_id: "s1", recording_enabled: true }], { recording: { directory } }, { logger });
    await server.runtimes.start("s1");
    const secret = "password=hunter2hunter2"; // pragma: allowlist secret
    const answer = await ask(server, "POST", `${S1}/annotate`, {
      label: " deploy ",
      description: secret,
      severity: "high",
    });
    expect(answer).toEqual({ status: 200, body: { ts: NOW, seq: expect.any(Number) } });
    const kept = server.hub.registry.get("s1")?.events.at(-1);
    expect(kept).toMatchObject({
      type: "annotation",
      seq: answer.body.seq,
      data: { label: "deploy", severity: "high", source: "agent", principal: "root" },
    });
    expect(JSON.stringify([kept, said])).not.toContain("hunter2");
    expect(said).toContainEqual(
      expect.objectContaining({
        action: "session.annotate",
        principal: "root",
        session_id: "s1",
        source_ip: "unknown",
      }),
    );
    await server.runtimes.stopAll();
    const recorded = await server.runtimes.recordingStore.getEntries("s1", { event: "annotation" });
    expect(recorded).toHaveLength(1);
  });

  it.each([
    [{}, 422, "label is required"],
    [{ label: "  " }, 422, "label is required"],
    [{ label: "x", severity: "loud" }, 400, "invalid severity: loud"],
  ])("needs a label and a severity there is: %j", async (body, status, detail) => {
    expect(await ask(serve(), "POST", `${S1}/annotate`, body)).toEqual({ status, body: { detail } });
  });
});

/** A log that keeps what was done, and by whom. */
function auditLog(): { said: Record<string, unknown>[]; logger: Logger } {
  const said: Record<string, unknown>[] = [];
  const quiet = () => undefined;
  const logger: Logger = {
    trace: quiet,
    debug: quiet,
    warn: quiet,
    error: quiet,
    info: (fields, message) =>
      void (message === "audit_event" && fields.action !== "auth.success" && said.push(fields)),
    child: () => logger,
  };
  return { said, logger };
}

describe("what is written down of who did what", () => {
  it("names the owner alone whom the change made it, for as long as the session is there", async () => {
    const { said, logger } = auditLog();
    const { server, app } = built(() => serve([{ session_id: "s1", owner: "ada" }], {}, { logger }));
    const update = vi.spyOn(app.sessions, "update");
    update.mockImplementationOnce(async () => {
      server.registry.remove("s1");
      return {} as never;
    });
    await ask(server, "PATCH", S1, { owner: "eve" });
    server.registry.add({ ...must(serve([{ session_id: "s1" }]).registry.definition("s1"), "s1"), owner: "ada" });
    // Somebody else makes them the owner while the name is changed.
    update.mockImplementationOnce(async () => {
      server.registry.replace({ ...must(server.registry.definition("s1"), "s1"), owner: "eve" });
      return {} as never;
    });
    await ask(server, "PATCH", S1, { display_name: "x" });
    expect(said).toEqual([]);
  });

  it("notes a description, or that there is none", async () => {
    const server = serve();
    await server.runtimes.start("s1");
    await ask(server, "POST", `${S1}/annotate`, { label: "a" });
    await ask(server, "POST", `${S1}/annotate`, { label: "b", description: "why" });
    const events = [...must(server.hub.registry.get("s1"), "the worker").events];
    const notes = events
      .filter(({ type }) => type === "annotation")
      .map(({ data }) => (data as Record<string, unknown>).description);
    expect(notes).toEqual(["", "why"]);
    await server.runtimes.stopAll();
  });

  it("names each change", async () => {
    const { said, logger } = auditLog();
    const server = serve([], {}, { logger });
    await ask(server, "POST", "/api/sessions", { session_id: "s1" }, bearer("root", ["admin"]));
    await ask(server, "PATCH", S1, { owner: "eve" });
    await ask(server, "PATCH", S1, { owner: "eve" });
    await ask(server, "DELETE", S1);
    await ask(server, "POST", "/api/sessions", { session_id: "s2" });
    await ask(server, "POST", "/api/sessions", { session_id: "s3" });
    await ask(server, "DELETE", "/api/sessions", { filter: { state: "stopped" } });
    await ask(server, "DELETE", "/api/sessions", { filter: {} });
    expect(said.map(({ action, session_id, detail }) => [action, session_id, detail])).toEqual([
      ["session.create", "s1", {}],
      ["session.owner_change", "s1", { from: null, to: "eve" }],
      ["session.delete", "s1", {}],
      ["session.create", "s2", {}],
      ["session.create", "s3", {}],
      ["session.bulk_delete", "s2,s3", { count: 2, filter: { state: "stopped" } }],
    ]);
  });

  it.each(OWNER_CHANGES)("tells who took a session from whom: $body", async ({ body, status, records }) => {
    const { said, logger } = auditLog();
    const server = serve([{ session_id: "s1", owner: "ada" }], {}, { logger });
    expect((await ask(server, "PATCH", S1, body, bearer("root", ["admin"]))).status).toBe(status);
    expect(
      said.map(({ action, detail, principal, tenant_id, session_id, session_tenant_id }) => ({
        ...{ action, detail, principal, tenant_id, session_id, session_tenant_id },
      })),
    ).toEqual(records);
  });
});
