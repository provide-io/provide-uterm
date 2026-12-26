//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { chmodSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { CaptureStateStore } from "../capturestate/index.ts";
import { encodeJwt } from "../serverauth/index.ts";
import { socketFolder } from "../testing/capture-peer.ts";
import { must } from "../testing/golden.ts";
import { JWT_SECRET } from "../testing/jwt-auth.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, badlySent, bearer, NOW, REFUSED_BODIES, serve } from "../testing/served.ts";
import { HEADER_AUTH } from "../testing/sharing.ts";
import { asPerson, TENANTS } from "../testing/tenants.ts";
import type { BootstrapOptions, BootstrappedServer } from "./bootstrap.ts";
import type { SessionDefinition } from "./session-status.ts";

const PATH = "/api/previous-sessions";
const [PRIVATE, OPERATOR, PUBLIC] = [1, 2, 3].map((pid) => `pam-alice-capture-${pid}-10`) as [string, string, string];
type Ended = { session_id: string; owner: string | null; tenant_id: string | null; visibility: string };
const ENDED: Ended[] = [
  { session_id: PRIVATE, owner: "alice", tenant_id: null, visibility: "private" },
  { session_id: OPERATOR, owner: "alice", tenant_id: null, visibility: "operator" },
  { session_id: PUBLIC, owner: "bob", tenant_id: null, visibility: "public" },
];

let home: string;
const log = recording();
beforeEach(() => {
  home = socketFolder();
  log.lines.length = 0;
});

/** A server on which `ended` have been, the last of them the newest. */
async function left(
  ended: readonly Ended[] = ENDED,
  options: BootstrapOptions = {},
  document: Record<string, unknown> = {},
): Promise<BootstrappedServer> {
  let now = NOW - 100;
  const directory = join(home, "state");
  const store = new CaptureStateStore({ directory, persist: false, keepDays: 7, scrollbackLines: 9, now: () => now });
  for (const one of ended) {
    now += 10;
    await store.begin({
      display_name: "a login",
      connector_type: "pty_capture",
      connector_config: { socket_path: "/run/x.sock" },
      input_mode: "open",
      auto_start: true,
      tags: [],
      recording_enabled: null,
      created_at: "2026-10-19T12:00:00Z",
      ephemeral: false,
      ...one,
    } as SessionDefinition);
    const { session_id: id } = one;
    await store.saveScreen(id, { ansi: `tok-a of ${id}`, cols: 80, rows: 24, scrollback: ["tok-b", "two"] });
    await store.end(id);
  }
  const kept = { session_persistence: { previous_keep_days: 7, state_dir: directory }, ...document };
  const server = serve([], kept, { logger: log.logger, ...options });
  const stop = await server.app.start();
  onTestFinished(stop);
  return server;
}

const onDisk = (id: string) => readFileSync(join(home, "state", "previous", `${id}.json`), "utf-8");
const patch = (server: BootstrappedServer, id: string, body: unknown, headers = ADMIN) =>
  ask(server, "PATCH", `${PATH}/${id}`, body, headers);
const listed = async (server: BootstrappedServer, headers = ADMIN) =>
  (await ask(server, "GET", PATH, undefined, headers)).body.sessions.map(({ id }: { id: string }) => id);
/** An admin whose grant is for one session. */
const adminOf = (session: string) => {
  const claims = { sub: "scoped", roles: ["admin"], admin_session_scope: session, exp: NOW + 60 };
  const issued = { iss: "provide-uterm", aud: "provide-uterm-server", iat: NOW };
  return { Authorization: `Bearer ${encodeJwt({ ...claims, ...issued }, JWT_SECRET)}` };
};
const NEEDS_ADMIN = { status: 403, body: { detail: "admin privileges required" } };
const unknown = (id: string) => ({ status: 404, body: { detail: `unknown previous session: ${id}` } });

describe("people of tenants", () => {
  const { previous } = TENANTS;

  it.each(Object.keys(previous.people))("%s", async (who) => {
    const { listed: wanted, answers } = must(previous.people[who], who);
    const server = await left(previous.ended, {}, HEADER_AUTH);
    const headers = asPerson(who);
    expect((await listed(server, headers)).toSorted()).toEqual(wanted.toSorted());
    for (const [method, ids] of Object.entries(answers)) {
      const got: Record<string, unknown> = {};
      for (const id of Object.keys(ids)) {
        const body = method === "PATCH" ? { visibility: "private" } : undefined;
        const { status } = await ask(server, method, `${PATH}/${id}`, body, headers);
        got[id] = { 404: "not there", 403: "refused" }[status] ?? status;
      }
      expect(got, method).toEqual(ids);
    }
  });
});

it("is changed by nothing that is not called JSON", async () => {
  const server = await left();
  const before = onDisk(PRIVATE);
  const change = { visibility: "public" };
  expect(await badlySent(server, "PATCH", `${PATH}/${PRIVATE}`, change, ADMIN)).toEqual(REFUSED_BODIES);
  expect(onDisk(PRIVATE)).toBe(before);
  expect((await patch(server, PRIVATE, change)).status).toBe(200);
});

describe("reading", () => {
  it("lists them, the last to end first, and shows one with its screen", async () => {
    const server = await left();
    const { body } = await ask(server, "GET", PATH);
    const summary = {
      id: PUBLIC,
      display_name: "a login",
      owner: "bob",
      tenant_id: null,
      ended_at: NOW - 70,
      cols: 80,
      rows: 24,
    };
    expect(body.sessions).toHaveLength(3);
    expect(body.sessions[0]).toEqual(summary);
    expect(await ask(server, "GET", `${PATH}/${PUBLIC}`)).toEqual({
      status: 200,
      body: { ...summary, screen: `tok-a of ${PUBLIC}`, scrollback: ["tok-b", "two"] },
    });
  });

  it.each([
    ["its owner", bearer("alice", ["viewer"]), [OPERATOR, PRIVATE]],
    ["an operator", bearer("olga", ["operator"]), [PUBLIC, OPERATOR]],
    ["anybody else", bearer("vera", ["viewer"]), []],
    ["an admin", ADMIN, [PUBLIC, OPERATOR, PRIVATE]],
    ["the admin of one", adminOf(PRIVATE), [PRIVATE]],
    ["an admin who may only read", bearer("eve", ["admin"], undefined, "session.read"), []],
    ["one who may not read", bearer("alice", ["viewer"], undefined, "profile.read"), []],
    ["a share viewer", bearer(`share:${PRIVATE}:viewer`, ["admin"]), []],
  ])("is for %s", async (_who, headers, wanted) => {
    const server = await left();
    expect(await listed(server, headers)).toEqual(wanted);
    for (const id of [PRIVATE, OPERATOR, PUBLIC]) {
      const answer = await ask(server, "GET", `${PATH}/${id}`, undefined, headers);
      expect(answer.status, id).toBe(wanted.includes(id) ? 200 : 403);
    }
  });

  it("refuses in the words of the live session's", async () => {
    const server = await left();
    const answer = await ask(server, "GET", `${PATH}/${PRIVATE}`, undefined, bearer("vera", ["viewer"]));
    expect(answer).toEqual({ status: 403, body: { detail: "insufficient privileges" } });
    expect(await ask(server, "GET", `${PATH}/pam-x-capture-1-1`)).toEqual(unknown("pam-x-capture-1-1"));
    expect((await ask(server, "GET", `${PATH}/a.b`)).status).toBe(422);
    expect((await ask(server, "GET", PATH, undefined, {})).status).toBe(401);
  });

  it("shows what the output policy lets a reader see", async () => {
    const server = await left(ENDED, {
      outputPolicy: async () => [{ pattern: "tok-[a-z]", replacement: "[TOKEN]" }],
    });
    const { body } = await ask(server, "GET", `${PATH}/${PUBLIC}`);
    expect([body.screen, body.scrollback]).toEqual([`[TOKEN] of ${PUBLIC}`, ["[TOKEN]", "two"]]);
  });

  it("finds none whose file is gone", async () => {
    const server = await left();
    rmSync(join(home, "state", "previous", `${PUBLIC}.json`));
    expect(await ask(server, "GET", `${PATH}/${PUBLIC}`)).toEqual(unknown(PUBLIC));
  });

  it("shows one of which the file has no screen", async () => {
    await left();
    const path = join(home, "state", "previous", `${PUBLIC}.json`);
    writeFileSync(path, JSON.stringify({ ...JSON.parse(onDisk(PUBLIC)), screen: null }));
    const server = await left([]);
    const { body } = await ask(server, "GET", `${PATH}/${PUBLIC}`);
    expect(body).toMatchObject({ cols: 0, rows: 0, screen: "", scrollback: ["tok-b", "two"] });
  });
});

describe("changing", () => {
  it("sets whose it is and who may see it, and says so to the audit", async () => {
    const server = await left();
    const changes = { owner: "betty:7", visibility: "private" };
    const answer = await patch(server, PUBLIC, changes);
    expect(answer).toMatchObject({ status: 200, body: { id: PUBLIC, owner: "betty:7", ended_at: NOW - 70 } });
    expect(answer.body).not.toHaveProperty("screen");
    expect(JSON.parse(onDisk(PUBLIC))).toMatchObject({
      session: changes,
      screen: { ansi: `tok-a of ${PUBLIC}` },
      scrollback: ["tok-b", "two"],
    });
    expect(await listed(server, bearer("betty:7", ["viewer"]))).toEqual([PUBLIC]);
    expect(await listed(server, bearer("bob", ["viewer"]))).toEqual([]);
    const audited = log.lines.filter(({ fields }) => fields.action === "previous_session.update");
    expect(audited.map(({ fields }) => fields)).toEqual([
      expect.objectContaining({ session_id: PUBLIC, detail: changes }),
    ]);
  });

  it("is for an admin of the whole server who may change and take over", async () => {
    const server = await left();
    const scopes = (scope: string) => bearer("eve", ["admin"], undefined, scope);
    const before = onDisk(PRIVATE);
    for (const headers of [
      bearer("alice", ["viewer"]),
      bearer("olga", ["operator"]),
      adminOf(PRIVATE),
      bearer(`share:${PRIVATE}:viewer`, ["admin"]),
      scopes("session.read"),
      scopes("session.control.hijack"),
      scopes("session.control.update"),
    ]) {
      expect(await patch(server, PRIVATE, { owner: "eve" }, headers)).toEqual(NEEDS_ADMIN);
      // Nor is what they sent judged.
      expect(await patch(server, PRIVATE, "{", headers)).toEqual(NEEDS_ADMIN);
    }
    vi.spyOn(server.hub.authorization, "canMutateSession").mockResolvedValueOnce(false);
    expect(await patch(server, PRIVATE, { owner: "eve" })).toEqual(NEEDS_ADMIN);
    expect(onDisk(PRIVATE)).toBe(before);
    const both = scopes("session.control.hijack session.control.update");
    expect((await patch(server, PRIVATE, { owner: "eve" }, both)).status).toBe(200);
  });

  it.each([
    [undefined, "invalid request body"],
    ["{", "invalid request body"],
    ["[1]", "invalid request body"],
    ["null", "invalid request body"],
    ["7", "invalid request body"],
    [{}, "a previous session takes owner and/or visibility, nothing else"],
    [{ owner: "x", display_name: "y" }, "a previous session takes owner and/or visibility, nothing else"],
    [{ owner: null }, "owner must be a string"],
    [{ owner: 7 }, "owner must be a string"],
    [{ owner: "x", visibility: "secret" }, /invalid visibility/],
    [{ visibility: null }, /invalid visibility/],
  ])("does not take %j", async (body, detail) => {
    const server = await left();
    const before = onDisk(PRIVATE);
    const answer = await patch(server, PRIVATE, body);
    expect(answer.status).toBe(422);
    expect(answer.body.detail).toEqual(typeof detail === "string" ? detail : expect.stringMatching(detail));
    expect(onDisk(PRIVATE)).toBe(before);
  });

  it("finds none that nobody kept, whose file is gone, or on a server without them", async () => {
    const server = await left();
    expect(await patch(server, "pam-x-capture-1-1", "{")).toEqual(unknown("pam-x-capture-1-1"));
    expect((await patch(server, "a.b", {})).status).toBe(422);
    rmSync(join(home, "state", "previous", `${PUBLIC}.json`));
    expect(await patch(server, PUBLIC, { owner: "x" })).toEqual(unknown(PUBLIC));
    expect(await listed(server)).toEqual([OPERATOR, PRIVATE]);
    expect(await patch(serve([]), PRIVATE, { owner: "x" })).toEqual(unknown(PRIVATE));
  });

  it("says that it was not saved", async () => {
    const server = await left();
    const folder = join(home, "state", "previous");
    chmodSync(folder, 0o500);
    onTestFinished(() => chmodSync(folder, 0o700));
    const answer = await patch(server, PRIVATE, { owner: "x" });
    expect(answer).toEqual({ status: 500, body: { detail: "previous session not saved" } });
    expect(await listed(server, bearer("alice", ["viewer"]))).toEqual([OPERATOR, PRIVATE]);
  });

  it("hides no fault of its own", async () => {
    const server = await left();
    vi.spyOn(CaptureStateStore.prototype, "updatePrevious").mockRejectedValueOnce(new Error("boom"));
    await expect(patch(server, PRIVATE, { owner: "x" })).rejects.toThrow("boom");
    vi.restoreAllMocks();
  });
});
