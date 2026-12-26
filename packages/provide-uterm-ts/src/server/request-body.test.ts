//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What each door makes of a body that is not what it should be: never the same as of an empty one. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { ask, badlySent, bearer, REFUSED_BODIES, serve } from "../testing/served.ts";
import { built, HEADER_AUTH } from "../testing/sharing.ts";
import { readableJson, sentJson } from "./request-body.ts";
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

const { bodies: BODIES, routes: DOORS } = loadGolden<{ bodies: Sent[]; routes: Door[] }>("requestbodies_golden.json");

const ROOT = { "x-uterm-principal": "alice", "x-uterm-role": "admin", "x-uterm-tenant": "acme" };
const NOT_UTF8 = "There was an error parsing the body";

/** A server with one of everything, and what fills the names in a path. */
async function build() {
  const directory = mkdtempSync(join(tmpdir(), "uterm-bodies-"));
  onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
  vi.spyOn(SessionLifecycle.prototype, "start").mockResolvedValue(undefined as never);
  onTestFinished(() => void vi.restoreAllMocks());
  const session = { session_id: "s1", connector_type: "shell", auto_start: false, tenant_id: "acme" };
  const { server, app } = built(() =>
    serve([session], { auth: { ...HEADER_AUTH.auth, api_keys_enabled: true }, profiles: { directory } }),
  );
  onTestFinished(() => server.runtimes.stopAll());
  server.hub.registerWorker("s1", { sendText: async () => undefined }, "hijack");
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

/** The rule for doors whose rows are older than it: they judge a body as all others do. */
function wantedOf({ path, statuses, details }: Door, at: number): [number, string | null] {
  const { name } = BODIES[at] as Sent;
  const readsByHand = path.startsWith("/api/fanout/") || path.startsWith("/api/graphical-targets");
  if (readsByHand && name === "no UTF-8") {
    return [400, NOT_UTF8];
  }
  if ((readsByHand && /^the good one (as (plain|a form)|of no type)/.test(name)) || isNothing(path, name)) {
    return [422, null];
  }
  return [statuses[at] as number, details[at] ?? null];
}

/** Whether an empty object asks for nothing here, and is refused for that. */
const isNothing = (path: string, name: string) =>
  name === "an empty object" && /\/(?:annotate|send|grants)$/.test(path);

describe.each(DOORS)("$method $path", (door) => {
  it.each(BODIES.map(({ name }, at) => [name, at] as const))("with %s", async (_name, at) => {
    const { server, audit, filled } = await build();
    const { body, type } = BODIES[at] as Sent;
    const path = await filled(door.path);
    const content = body === "@good" ? Buffer.from(JSON.stringify(door.good)) : body && Buffer.from(body, "hex");
    const request = new Request(`http://127.0.0.1${path}`, {
      method: door.method,
      headers: { ...ROOT, ...(type !== null && { "content-type": type }) },
      ...(content !== null && { body: content as Uint8Array<ArrayBuffer> }),
    });
    audit.mockClear();
    const answer = await server.app.handle(request);
    const [status, detail] = wantedOf(door, at);
    expect(answer.status).toBe(status);
    if (detail !== null) {
      expect(await answer.json()).toEqual({ detail });
    }
    if (status >= 400) {
      expect(audit.mock.calls.filter(([{ action }]) => !action.startsWith("auth."))).toEqual([]);
    }
  });
});

/** Doors that the corpus does not have, judged like all others. */
it.each<[string, Record<string, unknown>]>([
  ["/api/pam-events", { event: "open", username: "alice", tty: "pts/1" }],
  ["/worker/s1/gui/attach", { target_id: "console" }],
  ["/api/sessions/s1/viewers/revoke", {}],
])("%s takes for JSON only what is called that", async (path, good) => {
  const root = bearer("root", ["admin"], "acme");
  const target = { target_id: "console", tenant_id: "acme", protocol: "memory", width: 8, height: 4 };
  const { server, app } = built(() =>
    serve([{ session_id: "s1", connector_type: "shell", auto_start: false, tenant_id: "acme" }], {
      graphical_targets: [target],
    }),
  );
  onTestFinished(() => server.runtimes.stopAll());
  const audit = vi.spyOn(app.audit, "record");
  expect(await badlySent(server, "POST", path, good, root)).toEqual(REFUSED_BODIES);
  expect(audit.mock.calls.filter(([{ action }]) => !action.startsWith("auth."))).toEqual([]);
  expect((await ask(server, "GET", "/api/sessions", undefined, root)).body).toHaveLength(1);
  expect((await ask(server, "POST", path, good, root)).status).toBe(200);
});

it("skips the mark that some programs put before a text", async () => {
  const headers = { "content-type": "application/json" };
  const sent = (body: string) => new Request("http://127.0.0.1/", { method: "POST", headers, body });
  expect(await sentJson(sent('\ufeff{"a": 1}'))).toEqual({ a: 1 });
  expect(await readableJson(sent("\ufeff{"))).toBeUndefined();
});
