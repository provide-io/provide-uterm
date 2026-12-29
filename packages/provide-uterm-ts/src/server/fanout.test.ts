//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** One command for many sessions, asked for over HTTP and over a browser's socket. */

import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { noopLogger } from "../telemetry/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { ADMIN, ask, bearer, OPERATOR, serve } from "../testing/served.ts";
import { type FakeSocket, joinBrowser, joinWorker, known, WORKER_TOKEN } from "../testing/socket-harness.ts";
import type { BootstrapOptions } from "./bootstrap.ts";

type Document = Record<string, unknown>;

const OTHER_ADMIN = bearer("otto", ["admin"]);
const { audit_over_socket: OVER_SOCKET } = loadGolden<{
  audit_over_socket: { data: string; records: { event: string; detail: Document }[] };
}>("fanout_routes_golden.json");
const HEX_ID = /^[0-9a-f]{32}$/;
const GROUPS = "/api/fanout/groups";

/** What the operator's policy engine answers. */
let verdict: Document = { action: "allow" };
let engine: Server;
const sockets: FakeSocket[] = [];

beforeAll(async () => {
  engine = createServer((_request, response) => void response.end(JSON.stringify(verdict)));
  await new Promise<void>((resolve) => void engine.listen(0, "127.0.0.1", resolve));
});
afterAll(() => {
  engine.closeAllConnections();
  engine.close();
});
afterEach(async () => {
  await Promise.all(sockets.splice(0).map((socket) => socket.leave()));
});

/** The policy engine, as a configuration names it. */
const policed = () => ({
  governance: { policy_webhook_url: `http://127.0.0.1:${(engine.address() as AddressInfo).port}` },
});

/** A server with the sessions `a` and `b`, both of them connected, and what is written into its audit log. */
async function build(document: Document = {}, options: BootstrapOptions = {}) {
  const audited: Document[] = [];
  const logger = {
    ...noopLogger,
    info: (fields: Document, message: string) => void (message === "audit_event" && audited.push(fields)),
  };
  const auth = { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN };
  const server = serve(
    [{ session_id: "a" }, { session_id: "b" }],
    { auth, ...document },
    { ...options, logger: logger as unknown as BootstrapOptions["logger"] },
  );
  const workers = { a: await joinWorker(server.hub, "a"), b: await joinWorker(server.hub, "b") };
  sockets.push(workers.a, workers.b);
  /** Have each worker print `outputs` once it is typed into. */
  const answering = (outputs: Record<string, string>) => {
    for (const [id, worker] of Object.entries(workers)) {
      const written = worker.sendText.bind(worker);
      worker.sendText = async (payload) => {
        await written(payload);
        if (worker.received.at(-1)?.type === "data") {
          setTimeout(() => void worker.type(outputs[id] ?? ""), 0);
        }
      };
    }
  };
  /** Make a group of `workerIds` that waits no longer than it has to. */
  const group = async (workerIds: string[] = ["a", "b"]): Promise<string> => {
    const made = await ask(server, "POST", GROUPS, { name: "fleet", worker_ids: workerIds, quiesce_ms: 20 });
    expect(made.status).toBe(200);
    return made.body.group_id as string;
  };
  const typed = (id: "a" | "b") => workers[id].news().flatMap((frame) => (frame.type === "data" ? [frame.data] : []));
  const browser = async (principal = known("root", ["admin"])) => {
    const socket = await joinBrowser(server.hub, { workerId: "a", principal });
    sockets.push(socket);
    socket.news();
    return socket;
  };
  return { ...server, server, audited, workers, answering, group, typed, browser };
}

describe("a group over HTTP", () => {
  it("is made, listed, shared and forgotten, and each leaves a record", async () => {
    const { server, audited, group } = await build();
    const id = await group();
    expect(id).toMatch(HEX_ID);
    const listed = [{ group_id: id, name: "fleet", session_count: 2, mode: "parallel" }];
    expect(await ask(server, "GET", GROUPS)).toEqual({ status: 200, body: listed });
    expect((await ask(server, "GET", GROUPS, undefined, OTHER_ADMIN)).body).toEqual([]);
    const grant = await server.app.handle(
      new Request(`http://127.0.0.1${GROUPS}/${id}/grants`, {
        method: "POST",
        headers: { ...ADMIN, "content-type": "application/json" },
        body: '{"grantee": "otto"}',
      }),
    );
    expect([grant.status, await grant.text()]).toEqual([204, ""]);
    expect((await ask(server, "GET", GROUPS, undefined, OTHER_ADMIN)).body).toEqual(listed);
    expect((await ask(server, "DELETE", `${GROUPS}/${id}`, undefined, OTHER_ADMIN)).status).toBe(403);
    const gone = await server.app.handle(
      new Request(`http://127.0.0.1${GROUPS}/${id}`, { method: "DELETE", headers: ADMIN }),
    );
    expect(gone.status).toBe(204);
    expect((await ask(server, "GET", GROUPS)).body).toEqual([]);
    const done = audited.filter(({ action }) => action !== "auth.success");
    expect(done.map(({ action, principal, detail }) => [action, principal, detail])).toEqual([
      ["fanout.create_group", "root", { group_id: id, name: "fleet" }],
      ["fanout.grant_access", "root", { group_id: id, grantee: "otto" }],
      ["fanout.delete_group", "root", { group_id: id }],
    ]);
  });

  it("is for admins of the whole server, who are asked for nothing before that", async () => {
    const { server } = await build();
    for (const [method, path] of [
      ["POST", GROUPS],
      ["GET", GROUPS],
      ["DELETE", `${GROUPS}/x`],
      ["POST", `${GROUPS}/x/send`],
      ["POST", `${GROUPS}/x/grants`],
    ] as const) {
      expect(await ask(server, method, path, method === "POST" ? "{" : undefined, OPERATOR)).toEqual({
        status: 403,
        body: { error: "global admin role required" },
      });
    }
  });

  it.each(["{", "[]", "null"])("cannot be made of %s", async (body) => {
    const { server } = await build();
    expect(await ask(server, "POST", GROUPS, body)).toEqual({
      status: 422,
      body: { detail: "request body must be a JSON object" },
    });
  });

  it("holds only sessions there are, unless the server lets others in", async () => {
    const strict = await build();
    expect(await ask(strict, "POST", GROUPS, { name: "g", worker_ids: ["a", "ghost"] })).toEqual({
      status: 400,
      body: { error: "unknown fan-out session: ghost" },
    });
    const lax = await build({ fanout_allow_unknown_members: true });
    expect((await ask(lax, "POST", GROUPS, { name: "g", worker_ids: ["a", "ghost"] })).body).toMatchObject({
      session_count: 2,
    });
  });
});

describe("a command for a group", () => {
  it("is typed into every member, and what they print comes back", async () => {
    const { server, audited, group, typed, answering } = await build();
    const id = await group();
    answering({ a: "alpha", b: "beta" });
    const command = "mysql --password=hunter2 prod\r"; // pragma: allowlist secret
    const sent = await ask(server, "POST", `${GROUPS}/${id}/send`, { data: command });
    expect(sent.status).toBe(200);
    expect(sent.body).toMatchObject({
      group_id: id,
      send_id: expect.stringMatching(HEX_ID),
      command,
      results: [
        { worker_id: "a", ok: true, output_delta: "alpha", divergent: true },
        { worker_id: "b", ok: true, output_delta: "beta", divergent: true },
      ],
      divergent_sessions: ["a", "b"],
      failed_sessions: [],
      error: null,
      approval_required: false,
      approval_id: null,
    });
    expect([typed("a"), typed("b")]).toEqual([[command], [command]]);
    expect(audited.at(-1)).toMatchObject({
      action: "fanout.send",
      principal: "root",
      detail: { group_id: id, send_id: sent.body.send_id, command: "mysql --[PASSWORD_REDACTED] prod\r" },
    });
  });

  it("comes back as the sender may read it", async () => {
    const { server, group, answering } = await build(
      {},
      { outputPolicy: async () => [{ pattern: "tok-[a-z]+", replacement: "[TOKEN]" }] },
    );
    const id = await group();
    answering({ a: "tok-abc", b: "tok-xyz" });
    const sent = await ask(server, "POST", `${GROUPS}/${id}/send`, { data: "id\r" });
    expect(sent.body.results.map((row: Document) => row.output_delta)).toEqual(["[TOKEN]", "[TOKEN]"]);
  });

  it("goes no further than the policy engine lets it", async () => {
    const { server, group, typed } = await build(policed());
    const id = await group();
    verdict = { action: "deny", reason: "change freeze" };
    const denied = await ask(server, "POST", `${GROUPS}/${id}/send`, { data: "id\r" });
    expect(denied.body).toMatchObject({ error: "change freeze", results: [] });
    expect(typed("a")).toEqual([]);
  });

  it("waits for whoever has to approve it, and then goes out as their admin sent it", async () => {
    const { server, group, typed } = await build(policed());
    const id = await group();
    verdict = { action: "hold" };
    const held = await ask(server, "POST", `${GROUPS}/${id}/send`, { data: "id\r" });
    expect(held.body).toMatchObject({ approval_required: true, results: [] });
    expect(typed("a")).toEqual([]);
    const waiting = await ask(server, "GET", "/api/approvals", undefined, OTHER_ADMIN);
    expect(waiting.body).toMatchObject([{ is_fanout: true, submitter_id: "root", submitter_tenant_id: null }]);
    verdict = { action: "allow" };
    const approve = await ask(server, "POST", `/api/approvals/${held.body.approval_id}/approve`, {}, OTHER_ADMIN);
    expect(approve.status).toBe(200);
    await vi.waitFor(() => expect([typed("a"), typed("b")]).toEqual([["id\r"], ["id\r"]]));
  });
});

describe("a command for a group from a browser", () => {
  it("does what one over HTTP does, and leaves the same record", async () => {
    const { group, browser, typed, answering, audited } = await build();
    const id = await group();
    const page = await browser();
    answering({ a: "same", b: "same" });
    const { data: command, records } = OVER_SOCKET;
    await page.say({ type: "fanout_send", group_id: id, data: command });
    await vi.waitFor(() => expect(page.of("fanout_result")).toHaveLength(1));
    const [result] = page.of("fanout_result");
    expect(result).toEqual({
      type: "fanout_result",
      group_id: id,
      send_id: expect.stringMatching(HEX_ID),
      command,
      sent_at: expect.any(Number),
      results: ["a", "b"].map((worker_id) => ({
        worker_id,
        ok: true,
        output_delta: "same",
        elapsed_ms: expect.any(Number),
        divergent: false,
      })),
      divergent_sessions: [],
      failed_sessions: [],
      error: null,
      approval_required: false,
      approval_id: null,
    });
    expect([typed("a"), typed("b")]).toEqual([[command], [command]]);
    const ids = { group_id: id, send_id: result?.send_id };
    expect(audited.filter(({ action }) => action === "fanout.send")).toEqual(
      records.map(({ event: action, detail }) => ({
        action,
        principal: "root",
        tenant_id: null,
        session_tenant_id: null,
        session_id: "",
        source_ip: "198.51.100.7",
        detail: { ...detail, ...ids },
      })),
    );
  });

  it("says nothing about a group that is not theirs, nor about one that is not there", async () => {
    const { group, browser, typed, audited } = await build();
    const id = await group();
    const page = await browser(known("otto", ["admin"]));
    const before = audited.length;
    for (const group_id of [id, "ghost", ""]) {
      await page.say({ type: "fanout_send", group_id, data: "id\r" });
    }
    await page.say({ type: "ping" });
    expect(page.news().map(({ type }) => type)).toEqual(["pong"]);
    expect(typed("a")).toEqual([]);
    expect(audited).toHaveLength(before);
  });

  it("has to say what is sent, which may be nothing", async () => {
    const { audited, browser, group, typed } = await build();
    const id = await group();
    const page = await browser();
    const before = audited.length;
    await page.say({ type: "fanout_send", group_id: id });
    expect(page.of("error").map(({ message }) => message)).toEqual(["data is required"]);
    expect([typed("a"), audited.length]).toEqual([[], before]);
    await page.say({ type: "fanout_send", group_id: id, data: "" });
    await vi.waitFor(() => expect(page.of("fanout_result")).toHaveLength(1));
  });

  it("leaves other messages to whoever they are for", async () => {
    const { browser } = await build();
    const page = await browser();
    await page.say({ type: "ping" });
    expect(page.of("pong")).toHaveLength(1);
  });
});
