//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What each door makes of a body that is not what it should be: never the same as of an empty one. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { CaptureStateStore } from "../capturestate/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { ask, NOW, serve } from "../testing/served.ts";
import { built, HEADER_AUTH } from "../testing/sharing.ts";
import { sentJson } from "./request-body.ts";
import { SessionLifecycle } from "./session-lifecycle.ts";

interface Sent {
  name: string;
  /** In hexadecimal, or the good one, or none. */
  body: string | null;
  type: string | null;
}

interface Door {
  method: string;
  path: string;
  good: Record<string, unknown>;
  statuses: number[];
  details: (string | null)[];
}

/** What a door says to one body. */
interface Said {
  method: string;
  path: string;
  status: number;
  detail: string | null;
}

/** A field with a value, or with `count` times the character `of`. */
type Limit = Said & { others: Record<string, unknown>; field: string } & (
    | { value: number | string }
    | { value?: never; of: string; count: number }
  );

const {
  bodies: BODIES,
  routes: DOORS,
  needed: NEEDED,
  limits: LIMITS,
} = loadGolden<{ bodies: Sent[]; routes: Door[]; needed: (Said & { body: object })[]; limits: Limit[] }>(
  "requestbodies_golden.json",
);

const ROOT = { "x-uterm-principal": "alice", "x-uterm-role": "admin", "x-uterm-tenant": "acme" };

/** Where a server finds a login that has ended. */
async function ended(directory: string) {
  const store = new CaptureStateStore({ directory, persist: false, keepDays: 7, scrollbackLines: 9, now: () => NOW });
  await store.begin({
    session_id: "pam-bob-capture-4-10",
    display_name: "bob",
    connector_type: "pty_capture",
    connector_config: { socket_path: "/run/x.sock" },
    input_mode: "open",
    auto_start: true,
    tags: [],
    recording_enabled: null,
    created_at: "2026-10-19T12:00:00Z",
    ephemeral: false,
    owner: "bob",
    tenant_id: "acme",
    visibility: "public",
  });
  await store.saveScreen("pam-bob-capture-4-10", { ansi: "x", cols: 80, rows: 25, scrollback: [] });
  await store.end("pam-bob-capture-4-10");
  return { session_persistence: { previous_keep_days: 7, state_dir: directory } };
}

/** A server with one of everything, and what fills the names in a path. */
async function build() {
  const directory = mkdtempSync(join(tmpdir(), "uterm-bodies-"));
  onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
  vi.spyOn(SessionLifecycle.prototype, "start").mockResolvedValue(undefined as never);
  onTestFinished(() => void vi.restoreAllMocks());
  const session = { session_id: "s1", connector_type: "shell", auto_start: false, tenant_id: "acme" };
  const kept = {
    ...(await ended(join(directory, "ended"))),
    profiles: { directory: join(directory, "profiles") },
    graphical_targets: [{ target_id: "console", tenant_id: "acme", protocol: "memory", width: 8, height: 4 }],
  };
  const { server, app } = built(() =>
    serve([session], { auth: { ...HEADER_AUTH.auth, api_keys_enabled: true }, ...kept }),
  );
  onTestFinished(await server.app.start());
  server.hub.registerWorker("s1", { sendText: async () => undefined }, "hijack");
  expect((await ask(server, "POST", "/worker/s1/gui/attach", { target_id: "console" }, ROOT)).status).toBe(200);
  const goodAt = (path: string) => DOORS.find((door) => door.path === path)?.good;
  const made = async (path: string, key: string) => {
    const { body } = await ask(server, "POST", path, goodAt(path), ROOT);
    return String(body[key]);
  };
  const names: Record<string, () => Promise<string>> = {
    "{profile}": () => made("/api/profiles", "profile_id"),
    "{group}": () => made("/api/fanout/groups", "group_id"),
    "{target}": () => made("/api/graphical-targets", "target_id"),
    "{lease}": () => made("/worker/s1/hijack/acquire", "hijack_id"),
  };
  return {
    server,
    audit: vi.spyOn(app.audit, "record"),
    async filled(path: string) {
      const [name] = /\{\w+\}/.exec(path) ?? [];
      return name === undefined ? path : path.replace(name, await (names[name] as () => Promise<string>)());
    },
  };
}

/** Send `content` to a door of a server of its own, which has to answer so, and to do nothing if it refuses. */
async function judge(method: string, path: string, content: Buffer | null, type: string | null, said: Said) {
  const { server, audit, filled } = await build();
  const request = new Request(`http://127.0.0.1${await filled(path)}`, {
    method,
    headers: { ...ROOT, ...(type !== null && { "content-type": type }) },
    ...(content !== null && { body: content as Uint8Array<ArrayBuffer> }),
  });
  audit.mockClear();
  const answer = await server.app.handle(request);
  expect(answer.status).toBe(said.status);
  if (said.detail !== null) {
    const { detail, error } = (await answer.json()) as { detail?: string; error?: string };
    expect(detail ?? error).toBe(said.detail);
  }
  if (said.status >= 400) {
    expect(audit.mock.calls.filter(([{ action }]) => !action.startsWith("auth."))).toEqual([]);
  }
}

describe.each(DOORS)("$method $path", ({ method, path, good, statuses, details }) => {
  it.each(BODIES.map(({ name }, at) => [name, at] as const))("with %s", async (_name, at) => {
    const { body, type } = BODIES[at] as Sent;
    const content = body === "@good" ? Buffer.from(JSON.stringify(good)) : body && Buffer.from(body, "hex");
    const said = { method, path, status: statuses[at] as number, detail: details[at] ?? null };
    await judge(method, path, content as Buffer | null, type, said);
  });
});

it.each(NEEDED)("$path says $status to $body", (said) =>
  judge(said.method, said.path, Buffer.from(JSON.stringify(said.body)), "application/json", said),
);

it.each(
  LIMITS.map((row) => {
    const value = row.value === undefined ? row.of.repeat(row.count) : row.value;
    const size = row.value === undefined ? `${row.count} times ${row.of}` : JSON.stringify(row.value);
    return { ...row, sent: { ...row.others, [row.field]: value }, size };
  }),
)("$path says $status to $field of $size", ({ sent, ...said }) =>
  judge(said.method, said.path, Buffer.from(JSON.stringify(sent)), "application/json", said),
);

it("accepts optional whitespace between the JSON media type and its parameters", async () => {
  const headers = { "content-type": "application/json \t; charset=utf-8" };
  const body = '{"a": 1}';
  expect(await sentJson(new Request("http://127.0.0.1/", { method: "POST", headers, body }))).toEqual({ a: 1 });
});

it("skips the mark that some programs put before a text", async () => {
  const headers = { "content-type": "application/json" };
  const body = '\ufeff{"a": 1}';
  expect(await sentJson(new Request("http://127.0.0.1/", { method: "POST", headers, body }))).toEqual({ a: 1 });
});
