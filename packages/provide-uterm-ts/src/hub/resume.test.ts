//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { InMemoryResumeStore, RESUME_TTL_S, ResumeTokens } from "./index.ts";

function store() {
  const clock = { mono: 10, wall: 1_700_000_000 };
  return { clock, tokens: new InMemoryResumeStore({ now: () => clock.mono, wallNow: () => clock.wall }) };
}

describe("InMemoryResumeStore", () => {
  it("keeps what a connection was, under a token nobody can guess", async () => {
    const { clock, tokens } = store();
    const token = await tokens.create("w", "admin", "ann");
    expect(token).toMatch(/^[0-9a-f]{64}$/);
    expect(await tokens.create("w", "admin")).not.toBe(token);
    expect(await tokens.get(token)).toEqual({
      token,
      workerId: "w",
      role: "admin",
      expiresAt: clock.mono + RESUME_TTL_S,
      createdAt: clock.wall,
      holder: "ann",
      wasHijackOwner: false,
    });
  });

  it("gives a token up once, and does not use it up by looking", async () => {
    const { tokens } = store();
    const token = await tokens.create("w", "viewer");
    await tokens.get(token);
    const taken = await Promise.all([tokens.consume(token), tokens.consume(token)]);
    expect(taken.map((session) => session?.token)).toEqual([token, undefined]);
    expect(await tokens.get(token)).toBeUndefined();
  });

  it("does not hand out its own copy", async () => {
    const { tokens } = store();
    const token = await tokens.create("w", "viewer");
    const seen = await tokens.get(token);
    (seen as { role: string }).role = "admin";
    expect((await tokens.get(token))?.role).toBe("viewer");
  });

  it("notes who held the hijack, for a token it knows", async () => {
    const { tokens } = store();
    const token = await tokens.create("w", "admin");
    await tokens.markHijackOwner("unknown");
    expect((await tokens.get(token))?.wasHijackOwner).toBe(false);
    await tokens.markHijackOwner(token);
    expect((await tokens.get(token))?.wasHijackOwner).toBe(true);
    await tokens.revoke(token);
    expect(await tokens.get(token)).toBeUndefined();
  });

  it("forgets what has expired, whoever asks for what", async () => {
    const { clock, tokens } = store();
    const first = await tokens.create("w", "viewer");
    clock.mono += RESUME_TTL_S;
    expect(await tokens.get(first)).toBeDefined();
    clock.mono += 0.5;
    const second = await tokens.create("w", "viewer");
    expect(tokens.size).toBe(1);
    expect(await tokens.get(first)).toBeUndefined();
    clock.mono += RESUME_TTL_S + 1;
    expect(await tokens.consume(second)).toBeUndefined();
    expect(tokens.size).toBe(0);
  });
});

describe("ResumeTokens", () => {
  const PATIENCE_S = 0.02;

  it("lets whoever holds a token, and any token nobody holds, through at once", async () => {
    const tokens = new ResumeTokens(store().tokens, { detachTimeoutS: PATIENCE_S });
    const ws = {};
    const token = await tokens.issue("w", "admin", ws);
    expect(await tokens.ready(token, ws)).toBe(true);
    expect(await tokens.ready("unknown", ws)).toBe(true);
    expect(await tokens.ready(token, {})).toBe(false);
  });

  it("makes the next one wait until what the last one held is written", async () => {
    const tokens = new ResumeTokens(store().tokens);
    const ws = {};
    const token = await tokens.issue("w", "admin", ws);
    const order: string[] = [];
    const waited = tokens.ready(token, {}).then(async (ready) => {
      order.push(`ready ${ready} ${(await tokens.store.get(token))?.wasHijackOwner}`);
    });
    const mark = tokens.store.markHijackOwner.bind(tokens.store);
    tokens.store.markHijackOwner = async (one) => {
      await new Promise((resolve) => setTimeout(resolve, 5));
      order.push("written");
      await mark(one);
    };
    await tokens.release(ws, true);
    await waited;
    expect(order).toEqual(["written", "ready true true"]);
  });

  it("writes nothing but whose it is for a connection that held nothing, or no token", async () => {
    const tokens = new ResumeTokens(store().tokens);
    const ws = { holder: "ann" };
    const token = await tokens.issue("w", "admin", ws);
    expect((await tokens.store.get(token))?.holder).toBe("ann");
    await tokens.release({}, true);
    await tokens.release(ws, false);
    expect((await tokens.store.get(token))?.wasHijackOwner).toBe(false);
    expect(await tokens.ready(token, {})).toBe(true);
  });

  it("frees the token a connection had before", async () => {
    const tokens = new ResumeTokens(store().tokens, { detachTimeoutS: PATIENCE_S });
    const ws = {};
    const first = await tokens.issue("w", "admin", ws);
    const second = await tokens.store.create("w", "admin");
    tokens.bind(ws, second);
    expect(await tokens.ready(first, {})).toBe(true);
    expect(await tokens.ready(second, {})).toBe(false);
  });

  it("frees the token when nothing could be written", async () => {
    const tokens = new ResumeTokens(store().tokens);
    const ws = {};
    const token = await tokens.issue("w", "admin", ws);
    tokens.store.markHijackOwner = async () => {
      throw new Error("disk full");
    };
    await expect(tokens.release(ws, true)).rejects.toThrow("disk full");
    expect(await tokens.ready(token, {})).toBe(true);
  });
});
