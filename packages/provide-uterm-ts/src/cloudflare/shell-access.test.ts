//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who may use the shell of the edge.
 *
 * Replays the corpus of the Python Worker. The commands of such a session reach
 * every other one, and the registry, and ask nobody.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Edge } from "../testing/cf-edge.ts";
import { type Asked, Deployment, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { hashToken } from "../tunnel/index.ts";

interface Row {
  who: string | null;
  link?: string | null;
  bearer?: string;
  visibility?: string | null;
  method: string;
  path: string;
  body?: unknown;
  status: number;
  error?: string;
  detail?: string;
}

const GOLDEN = loadGolden<{
  session_id: string;
  people: Record<string, { subject: string; role: string; admin_session_scope?: string }>;
  object: Row[];
  worker: Row[];
  listed: Record<string, string[]>;
}>("cfshell_golden.json");
const SHELL = GOLDEN.session_id;

beforeEach(async () => {
  await stubWorkerd();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const entry = (visibility: string) => ({
  session_id: SHELL,
  owner: "alice",
  connector_type: "ushell",
  visibility,
  share_invite_hash: hashToken("invite"),
  share_invite_token: "share",
  share_token_hash: hashToken("share"),
  control_token_hash: hashToken("control"),
  worker_token_hash: hashToken("agent"),
});

const tokenOf = async (who: string): Promise<string> => {
  const { subject, role, ...confined } = GOLDEN.people[who] as (typeof GOLDEN.people)[string];
  return await tokenFor(subject, [role], confined);
};

async function asked({ who, link, bearer, method, body }: Row): Promise<Asked> {
  const token = bearer === undefined ? who && (await tokenOf(who)) : bearer === "deployment" ? WORKER_TOKEN : bearer;
  return {
    method: method === "WS" ? "GET" : method,
    headers: {
      ...(link && { Cookie: `uterm_tunnel_${SHELL}=${link}` }),
      ...(method === "WS" && { Upgrade: "websocket" }),
    },
    ...(token && { token }),
    ...(body !== undefined && { body }),
  };
}

/** What a row says of the answer. */
async function judged(row: Row, response: Response): Promise<unknown> {
  const { error, detail } = row.status >= 400 && row.method !== "WS" ? ((await response.json()) as Row) : {};
  return { status: response.status, ...(error && { error }), ...(detail && { detail }) };
}

const expected = ({ status, error, detail }: Row) => ({
  status,
  ...(error && { error }),
  ...(detail && { detail }),
});

const named = (rows: Row[]) =>
  rows.map((row) => {
    const { who, link, bearer, visibility, method, path, body } = row;
    const with_ = [link && `the ${link} link`, bearer && `the ${bearer} token`, body && JSON.stringify(body)];
    const name = [who ?? "nobody", ...with_, method, path, visibility].filter(Boolean).join(" ");
    return [name, row] as const;
  });

const fleet = (): Edge => {
  const edge = new Edge();
  const profile = { profile_id: "profile-1", owner: "alice", visibility: "shared", connector_type: "ushell" };
  edge.kv.entries.set(`session:${SHELL}`, JSON.stringify(entry("public")));
  edge.kv.entries.set("session:s1", JSON.stringify({ session_id: "s1", visibility: "public" }));
  edge.kv.entries.set("profile:profile-1", JSON.stringify(profile));
  return edge;
};

describe("a session that is a shell in the object", () => {
  it.each(named(GOLDEN.object))("answers %s", async (_name, row) => {
    const app = new Deployment(SHELL);
    if (row.visibility) {
      app.register(entry(row.visibility), SHELL);
    }
    // The corpus sends one with every request but those for a socket.
    const body = row.method === "GET" || row.method === "WS" ? undefined : {};
    const response = await app.ask(row.path, await asked({ ...row, body }));
    expect(await judged(row, response)).toEqual(expected(row));
  });

  it.each(named(GOLDEN.worker))("is behind a Worker that answers %s", async (_name, row) => {
    const edge = fleet();
    expect(await judged(row, await edge.ask(row.path, await asked(row)))).toEqual(expected(row));
    expect(edge.asked).toEqual([]);
  });

  it.each(Object.entries(GOLDEN.listed))("is or is not in the listing of %s", async (who, sessions) => {
    const response = await fleet().ask("/api/sessions", { token: await tokenOf(who) });
    const listed = (await response.json()) as Array<{ session_id: string }>;
    expect(listed.map(({ session_id }) => session_id).sort()).toEqual(sessions);
  });
});

it.each(["open", "hijack"])("waits for a generated shell's %s registry mode across eviction", async (input_mode) => {
  const id = "ushell-123456abcdef";
  const app = new Deployment(id);
  const path = `/ws/browser/${id}/term`;
  const token = await tokenFor("admin-1", ["admin"]);
  const first = await app.connect(path, { token });
  expect(first.take()[0]).toMatchObject({ type: "hello", input_mode: "hijack" });
  await app.hangUp(first);
  expect(app.kv.session(id)).toBeUndefined();
  app.evict();
  app.register({ visibility: "private", connector_type: "ushell", input_mode }, id);
  const next = await app.connect(path, { token });
  expect(next.take()[0]).toMatchObject({ type: "hello", input_mode });
  await app.hangUp(next);
});
