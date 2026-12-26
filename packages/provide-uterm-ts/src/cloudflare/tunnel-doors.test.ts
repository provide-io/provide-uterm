//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How long a tunnel's tokens open a door, and from where, by the corpus `tunnelinvites`. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Edge } from "../testing/cf-edge.ts";
import { type Asked, Deployment, stubWorkerd, WORKER_TOKEN } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { hashToken } from "../tunnel/token-hash.ts";

interface Door {
  name: string;
  stored: { expires_at?: unknown; issued_ip: string | null };
  ip_binding: boolean;
  address: string | null;
  now: number;
  let_in: Record<"worker" | "share" | "control" | "global", boolean>;
}

const { doors } = loadGolden<{ doors: Door[] }>("tunnelinvites_golden.json");

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  await stubWorkerd();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** The settings and the entry of a tunnel, and what its callers come with. */
function setUp({ stored, ip_binding, address, now }: Door) {
  vi.setSystemTime(now * 1000);
  const from = address === null ? {} : { "CF-Connecting-IP": address };
  const guest = (token: string): Asked => ({ headers: { ...from, Cookie: `uterm_tunnel_s1=${token}` } });
  return {
    settings: ip_binding ? { TUNNEL_IP_BINDING: "true" } : {},
    entry: {
      ...{ visibility: "private", owner: "ann", tunnel_type: "terminal", ...stored },
      worker_token_hash: hashToken("for the agent"),
      share_token_hash: hashToken("to watch"),
      control_token_hash: hashToken("to drive"),
    },
    agents: { worker: { token: "for the agent", headers: from }, global: { token: WORKER_TOKEN, headers: from } },
    guests: { share: guest("to watch"), control: guest("to drive") },
  };
}

describe("a tunnel's token", () => {
  it.each(doors)("lets somebody in as in the reference: $name", async (row) => {
    const { settings, entry, agents, guests } = setUp(row);
    const status = async (path: string, asked: Asked): Promise<number> => {
      const app = new Deployment("s1", settings);
      app.register(entry);
      return (await app.upgrade(path, asked)).status;
    };
    for (const path of ["/tunnel/s1", "/ws/worker/s1/term", "/ws/raw/s1"]) {
      expect([path, await status(path, agents.worker)]).toEqual([path, row.let_in.worker ? 101 : 403]);
      expect([path, await status(path, agents.global)]).toEqual([path, row.let_in.global ? 101 : 403]);
    }
    expect(await status("/ws/browser/s1/term", guests.share)).toBe(row.let_in.share ? 101 : 401);
    expect(await status("/ws/browser/s1/term", guests.control)).toBe(row.let_in.control ? 101 : 401);
  });

  it.each(doors)("wakes the session's object only if it does: $name", async (row) => {
    const { settings, entry, agents } = setUp(row);
    const edge = new Edge(settings);
    edge.kv.entries.set("session:s1", JSON.stringify({ session_id: "s1", ...entry }));
    const answers = Object.entries(agents).map(async ([who, { token, headers }]) => {
      const { status } = await edge.ask("/tunnel/s1", { token, headers: { ...headers, Upgrade: "websocket" } });
      return [who, status];
    });
    expect(Object.fromEntries(await Promise.all(answers))).toEqual({
      worker: row.let_in.worker ? 200 : 403,
      global: 200,
    });
  });
});
