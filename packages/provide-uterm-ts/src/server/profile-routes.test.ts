//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Saved connection targets: whose they are, what may change, and what a session opened from one is. */

import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import type { Logger } from "../telemetry/index.ts";
import { ADMIN, ask, bearer, NOW, OPERATOR, serve, VIEWER } from "../testing/served.ts";
import { built } from "../testing/sharing.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import { SessionValidationError } from "./session-body.ts";

type Document = Record<string, unknown>;

const PROFILES = "/api/profiles";
const OTHER = bearer("otto", ["operator"]);
const FORBIDDEN = { status: 403, body: { detail: "insufficient privileges" } };

let directory: string;
let audited: Document[];
let time: number;

beforeEach(() => {
  directory = join(mkdtempSync(join(tmpdir(), "uterm-profiles-")), "kept");
  onTestFinished(() => rmSync(join(directory, ".."), { recursive: true, force: true }));
  audited = [];
  time = NOW;
});

const file = () => join(directory, "profiles.json");

function build(document: Document = {}): BootstrappedServer {
  const log = (fields: Document, message: string) => void (message === "audit_event" && audited.push(fields));
  const logger = { trace: log, debug: log, info: log, warn: log, error: log, child: () => logger } as unknown as Logger;
  return serve([], { profiles: { directory }, ...document }, { logger, now: () => time });
}

/** Save a profile, and give it. */
async function saved(server: BootstrappedServer, body: Document, who = OPERATOR): Promise<Document> {
  const answer = await ask(server, "POST", PROFILES, body, who);
  expect(answer.status).toBe(200);
  return answer.body;
}

describe("a profile", () => {
  it("is what was asked for, and its maker's", async () => {
    const server = build();
    const sent = {
      profile_id: "mine",
      owner: "root",
      name: " db ",
      connector_type: "telnet",
      host: " h ",
      port: "2222",
      username: " u ",
      tags: [" a ", "", 7],
      input_mode: "hijack",
      recording_enabled: 1,
      visibility: "shared",
    };
    const profile = await saved(server, sent);
    expect(profile).toEqual({
      profile_id: expect.stringMatching(/^profile-[0-9a-f]{12}$/),
      owner: "olga",
      tenant_id: null,
      name: "db",
      connector_type: "telnet",
      host: "h",
      port: 2222,
      username: "u",
      tags: ["a", "7"],
      input_mode: "hijack",
      recording_enabled: true,
      visibility: "shared",
      created_at: NOW,
      updated_at: NOW,
    });
    expect(await ask(server, "GET", `${PROFILES}/${profile.profile_id}`)).toEqual({ status: 200, body: profile });
  });

  it("is an SSH target of one's own when nothing says otherwise", async () => {
    const plain = {
      name: "Unnamed",
      connector_type: "ssh",
      host: null,
      port: null,
      username: null,
      tags: [],
      input_mode: "open",
      recording_enabled: false,
      visibility: "private",
    };
    expect(await saved(build(), {})).toMatchObject(plain);
    const empty = { name: "", host: "  ", port: 0, username: null, tags: "a", recording_enabled: "" };
    expect(await saved(build(), empty)).toMatchObject(plain);
  });

  it("outlives the server, in a file nobody else may read", async () => {
    const profile = await saved(build(), { name: "kept" });
    // Though it was before.
    chmodSync(file(), 0o644);
    expect((await ask(build(), "GET", PROFILES)).body).toEqual([profile]);
    expect(statSync(file()).mode & 0o777).toBe(0o600);
    expect(statSync(directory).mode & 0o777).toBe(0o700);
  });

  it.each<[Document | string, string]>([
    ["[]", "request body must be a JSON object"],
    [{ connector_type: "vnc" }, "Input should be 'ssh', 'telnet', 'websocket', 'ushell' or 'shell'"],
    [{ input_mode: null }, "Input should be 'open' or 'hijack'"],
  ])("that is none is refused: %j", async (body, detail) => {
    const server = build();
    expect(await ask(server, "POST", PROFILES, body, OPERATOR)).toEqual({ status: 422, body: { detail } });
    expect((await ask(server, "GET", PROFILES)).body).toEqual([]);
  });

  it("is not for a viewer to save", async () => {
    expect(await ask(build(), "POST", PROFILES, {}, VIEWER)).toEqual(FORBIDDEN);
  });
});

describe("somebody else's profile", () => {
  it("is seen when it is shared, and changed by its owner and by admins", async () => {
    const server = build();
    const { profile_id: own } = await saved(server, { name: "own" }, OTHER);
    const { profile_id: shared } = await saved(server, { name: "shared", visibility: "shared" }, OTHER);
    const names = async (who: Record<string, string>) =>
      (await ask(server, "GET", PROFILES, undefined, who)).body.map((one: Document) => one.name);
    expect([await names(OPERATOR), await names(OTHER), await names(ADMIN)]).toEqual([
      ["shared"],
      ["own", "shared"],
      ["own", "shared"],
    ]);
    for (const [method, id, who, status] of [
      ["GET", own, OPERATOR, 403],
      ["GET", shared, OPERATOR, 200],
      ["GET", own, ADMIN, 200],
      ["PUT", shared, OPERATOR, 403],
      ["DELETE", shared, OPERATOR, 403],
      ["PUT", own, ADMIN, 200],
      ["PUT", shared, OTHER, 200],
    ] as const) {
      const answer = await ask(server, method, `${PROFILES}/${id}`, method === "PUT" ? {} : undefined, who);
      expect([method, answer.status], String(id)).toEqual([method, status]);
      expect(answer.body.detail).toBe(status === 403 ? "insufficient privileges" : undefined);
    }
    expect(await ask(server, "POST", `${PROFILES}/${own}/connect`, {}, OPERATOR)).toEqual(FORBIDDEN);
  });

  it.each([
    ["GET", ""],
    ["PUT", ""],
    ["DELETE", ""],
    ["POST", "/connect"],
  ])("is as unknown as one that never was: %s%s", async (method, rest) => {
    const answer = await ask(build(), method, `${PROFILES}/ghost${rest}`, method === "GET" ? undefined : {});
    expect(answer).toEqual({ status: 404, body: { detail: "unknown profile: ghost" } });
  });
});

describe("a change to a profile", () => {
  it("is made to what may change, and to nothing else", async () => {
    const server = build();
    const other = await saved(server, { name: "other" });
    const before = await saved(server, { name: "before", host: "h" });
    time += 5;
    const change = { name: "after", port: "22", tags: ["a"], owner: "otto", connector_type: "shell", created_at: 1 };
    const { status, body } = await ask(server, "PUT", `${PROFILES}/${before.profile_id}`, change, OPERATOR);
    expect(status).toBe(200);
    expect(body).toEqual({ ...before, name: "after", port: 22, tags: ["a"], updated_at: NOW + 5 });
    expect((await ask(server, "GET", PROFILES)).body).toEqual([other, body]);
  });

  it.each<[Document | string, string]>([
    ["7", "request body must be a JSON object"],
    [{ port: "ssh" }, "Input should be a valid integer, unable to parse string as an integer"],
    [{ visibility: "public" }, "Input should be 'private' or 'shared'"],
    [{ tags: [1] }, "Input should be a valid string"],
    [{ name: null }, "Input should be a valid string"],
  ])("is refused when it would be no profile: %j", async (body, detail) => {
    const server = build();
    const profile = await saved(server, {});
    const path = `${PROFILES}/${profile.profile_id}`;
    expect(await ask(server, "PUT", path, body, OPERATOR)).toEqual({ status: 422, body: { detail } });
    expect((await ask(server, "GET", path)).body).toEqual(profile);
  });

  it("may be its end", async () => {
    const server = build();
    const { profile_id: id } = await saved(server, {});
    const kept = await saved(server, { name: "kept" });
    expect(await ask(server, "DELETE", `${PROFILES}/${id}`, undefined, OPERATOR)).toEqual({
      status: 200,
      body: { ok: true },
    });
    expect((await ask(server, "GET", PROFILES)).body).toEqual([kept]);
  });
});

describe("a file that holds no profiles", () => {
  it.each([
    "{",
    "{}",
    "[7]",
    "[null]",
    '[{"profile_id": "p", "owner": "o", "name": "n", "created_at": 1, "updated_at": 1}]',
  ])("is not written over: %s", async (text) => {
    const server = build();
    await saved(server, {});
    writeFileSync(file(), text);
    await expect(ask(server, "GET", PROFILES)).rejects.toThrow(`Profiles store is corrupt at ${file()}`);
    await expect(ask(server, "POST", PROFILES, {})).rejects.toThrow("corrupt");
    expect(readFileSync(file(), "utf8")).toBe(text);
  });

  it("is not taken for one that is not there", async () => {
    const server = build();
    mkdirSync(file(), { recursive: true });
    await expect(ask(server, "GET", PROFILES)).rejects.toThrow("EISDIR");
  });
});

describe("a session from a profile", () => {
  it("goes where the profile points, with the password of whoever opens it", async () => {
    const server = build();
    const target = { name: "db", connector_type: "ssh", host: "127.0.0.1", port: 1, username: "u", tags: ["a"] };
    const { profile_id: id } = await saved(server, { ...target, recording_enabled: true, visibility: "shared" }, OTHER);
    const password = "hunter2"; // pragma: allowlist secret
    const { status, body } = await ask(server, "POST", `${PROFILES}/${id}/connect`, { password }, OPERATOR);
    expect(status).toBe(200);
    expect(body).toMatchObject({
      session_id: expect.stringMatching(/^connect-[0-9a-f]{12}$/),
      url: `/app/session/${body.session_id}`,
      display_name: "db",
      connector_type: "ssh",
      input_mode: "open",
      tags: ["a"],
      visibility: "private",
      owner: "olga",
      auto_start: true,
      recording_enabled: true,
    });
    expect(server.registry.definition(body.session_id)).toMatchObject({
      connector_config: { host: "127.0.0.1", port: 1, username: "u", password },
      ephemeral: true,
    });
    expect(JSON.stringify(body)).not.toContain(password);
    expect(readFileSync(file(), "utf8")).not.toContain(password);
    expect(audited.filter(({ action }) => action !== "auth.success")).toMatchObject([
      { action: "session.create", principal: "olga", session_id: body.session_id, detail: { profile_id: id } },
    ]);
    expect((await ask(server, "DELETE", `/api/sessions/${body.session_id}`)).status).toBe(200);
  });

  it("says no more than the profile does, and is found where the pages are", async () => {
    const server = build({ ui: { app_path: "/" } });
    const { profile_id: id } = await saved(server, { connector_type: "shell" });
    const { body } = await ask(server, "POST", `${PROFILES}/${id}/connect`, {}, OPERATOR);
    expect(body.url).toBe(`/session/${body.session_id}`);
    expect(server.registry.definition(body.session_id)?.connector_config).toEqual({});
    expect(body.recording_enabled).toBe(false);
    await ask(server, "DELETE", `/api/sessions/${body.session_id}`);
  });

  it("is unknown when it was deleted while somebody decided about it", async () => {
    const server = build();
    const { profile_id: id } = await saved(server, {});
    vi.spyOn(server.hub.authorization, "canReadProfile").mockImplementationOnce(async () => {
      await ask(server, "DELETE", `${PROFILES}/${id}`);
      return true;
    });
    expect(await ask(server, "GET", `${PROFILES}/${id}`)).toEqual({
      status: 404,
      body: { detail: `unknown profile: ${id}` },
    });
  });

  it("is refused to a viewer, and to a request without a body", async () => {
    const server = build();
    const { profile_id: id } = await saved(server, { visibility: "shared" });
    expect(await ask(server, "POST", `${PROFILES}/${id}/connect`, {}, VIEWER)).toEqual(FORBIDDEN);
    const { status, body } = await ask(server, "POST", `${PROFILES}/${id}/connect`, "", OPERATOR);
    expect([status, body.detail]).toEqual([422, "request body must be a JSON object"]);
    expect(server.registry.size).toBe(0);
  });

  it("is refused like any other that could not be", async () => {
    const { server, app } = built(() => build());
    const { profile_id: id } = await saved(server, {});
    vi.spyOn(app.sessions, "create").mockRejectedValueOnce(new SessionValidationError("it cannot be"));
    expect(await ask(server, "POST", `${PROFILES}/${id}/connect`, {})).toEqual({
      status: 422,
      body: { detail: "it cannot be" },
    });
  });
});
