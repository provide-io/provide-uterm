//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is read through a lease. */

import { describe, expect, it } from "vitest";
import type { BrowserRole } from "../hub/index.ts";
import type { RedactionRule } from "../redaction/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { ADMIN, ask, NOW, serve } from "../testing/served.ts";
import type { OutputPolicy } from "./output-policy.ts";

const { hijack_snapshot: SCREENS } = loadGolden<{
  hijack_snapshot: {
    name: string;
    role: BrowserRole;
    policy: Record<string, RedactionRule[]> | null;
    stored: Record<string, unknown>;
    snapshot: Record<string, unknown>;
    prompt_id: string;
  }[];
}>("security_output_golden.json");

/** A server whose one session is held, and where that lease is read. */
async function held(outputPolicy?: OutputPolicy) {
  const server = serve([{ session_id: "s1", input_mode: "hijack" }], {}, { outputPolicy });
  server.hub.registerWorker("s1", { sendText: async () => undefined }, "hijack");
  const { body } = await ask(server, "POST", "/worker/s1/hijack/acquire", { owner: "o" });
  return { server, lease: `/worker/s1/hijack/${body.hijack_id}`, id: body.hijack_id };
}

describe("the screen", () => {
  it.each(SCREENS)("$name", async ({ role, policy, stored, snapshot, prompt_id }) => {
    // Only an admin holds a lease here, so the rules of the row's role are its.
    const { server, lease } = await held(async () => policy?.[role] ?? []);
    const state = server.hub.registry.get("s1");
    const seq = (state?.eventSeq ?? 0) + 1;
    await server.hub.commitSnapshotEvent("s1", stored);
    const { body } = await ask(server, "GET", `${lease}/snapshot`);
    expect(body.snapshot).toEqual({ ...snapshot, event_seq: seq });
    expect(body.prompt_id).toBe(prompt_id);
    expect(state?.lastSnapshot).toEqual({ ...stored, event_seq: seq });
  });

  it("is waited for as long as was said, and no longer", async () => {
    const { server, lease, id } = await held();
    const { body } = await ask(server, "GET", `${lease}/snapshot?wait_ms=50`);
    expect(body).toEqual({
      ok: true,
      worker_id: "s1",
      hijack_id: id,
      snapshot: null,
      prompt_id: null,
      lease_expires_at: expect.any(Number),
    });
  });
});

describe("the events", () => {
  it("are those after the one named, and say whether there are more", async () => {
    const { server, lease, id } = await held();
    for (const type of ["a", "b", "c"]) {
      await server.hub.appendEvent("s1", type);
    }
    const all = await ask(server, "GET", `${lease}/events`);
    const seqs = all.body.events.map(({ seq }: { seq: number }) => seq);
    expect(all.body).toMatchObject({
      ok: true,
      worker_id: "s1",
      hijack_id: id,
      after_seq: 0,
      latest_seq: seqs.at(-1),
      min_event_seq: 1,
      has_more: false,
    });
    expect(all.body.lease_expires_at).toBeGreaterThan(NOW);
    const some = await ask(server, "GET", `${lease}/events?after_seq=${seqs.at(-3)}&limit=1`);
    expect(some.body).toMatchObject({ after_seq: seqs.at(-3), has_more: true, events: [{ type: "b" }] });
  });
});

describe("a read nobody can answer", () => {
  it.each([
    ["snapshot?wait_ms=49", ["wait_ms"]],
    ["snapshot?wait_ms=10001", ["wait_ms"]],
    ["events?after_seq=-1&limit=0", ["after_seq", "limit"]],
    ["events?limit=2001", ["limit"]],
  ])("is refused for what it asks, whatever lease it names: %s", async (query, wrong) => {
    const { server } = await held();
    const { status, body } = await ask(server, "GET", `/worker/s1/hijack/abc/${query}`, undefined, ADMIN);
    expect([status, body.detail.map(({ loc }: { loc: string[] }) => loc[1])]).toEqual([422, wrong]);
  });

  it.each(["snapshot", "events"])("names a lease that is none: %s", async (verb) => {
    const { server } = await held();
    expect(await ask(server, "GET", `/worker/s1/hijack/abc/${verb}`)).toEqual({
      status: 404,
      body: { error: "Invalid or expired hijack session." },
    });
  });
});
