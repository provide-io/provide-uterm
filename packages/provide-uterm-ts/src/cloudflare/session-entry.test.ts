//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ENTRY_TTL_S, MISSING_ENTRY_TTL_S, SessionEntry, type SessionRegistryKV } from "./index.ts";

const ENTRY = {
  display_name: "one",
  owner: "user-1",
  visibility: "private",
  worker_token_hash: "w-digest",
  share_token_hash: "s-digest",
  control_token_hash: "c-digest",
  issued_ip: "192.0.2.1",
  expires_at: 1234,
  presence: true,
};

/** A registry holding one answer, which counts how often it is asked. */
function registry(answer: () => string | null): { kv: SessionRegistryKV; asked: string[] } {
  const asked: string[] = [];
  const kv = {
    get: async (key: string) => {
      asked.push(key);
      return answer();
    },
  };
  return { kv: kv as unknown as SessionRegistryKV, asked };
}

describe("what the registry says of a session", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("is read off its entry", async () => {
    const { kv, asked } = registry(() => JSON.stringify(ENTRY));
    const entry = new SessionEntry(kv);
    await entry.refresh("s1");
    expect(asked).toEqual(["session:s1"]);
    expect(entry).toMatchObject({
      workerTokenHash: "w-digest",
      shareTokenHash: "s-digest",
      controlTokenHash: "c-digest",
      issuedIp: "192.0.2.1",
      expiresAt: 1234,
      presence: true,
      unreadable: false,
    });
    expect(entry.meta).toMatchObject({ display_name: "one", owner: "user-1", visibility: "private" });
  });

  it("is believed for a minute, and then a revocation counts", async () => {
    let answer: Record<string, unknown> = ENTRY;
    const { kv, asked } = registry(() => JSON.stringify(answer));
    const entry = new SessionEntry(kv);
    await entry.refresh("s1");
    answer = { ...ENTRY, share_token_hash: null, control_token_hash: "", worker_token_hash: null, expires_at: "soon" };
    vi.advanceTimersByTime(ENTRY_TTL_S * 1000 - 1);
    await entry.refresh("s1");
    expect(asked).toHaveLength(1);
    expect(entry.shareTokenHash).toBe("s-digest");
    vi.advanceTimersByTime(1);
    await entry.refresh("s1");
    expect(asked).toHaveLength(2);
    expect(entry.shareTokenHash).toBeUndefined();
    expect(entry.controlTokenHash).toBeUndefined();
    expect(entry.workerTokenHash).toBeUndefined();
    expect(entry.expiresAt).toBeUndefined();
  });

  it.each([
    ["is not JSON", () => "{"],
    ["is not an object", () => "7"],
    ["is from before the tokens were changed", () => JSON.stringify({ ...ENTRY, worker_token_hash: "old" })],
    ["is older still", () => JSON.stringify({ ...ENTRY, worker_token_hash: "old", credentials_at: 4 })],
    [
      "cannot be read",
      () => {
        throw new Error("registry down");
      },
    ],
  ])("stays as it was when the entry %s, and is asked again soon", async (_name, broken) => {
    const good = () => JSON.stringify({ ...ENTRY, credentials_at: 5 });
    let answer = good;
    const { kv, asked } = registry(() => answer());
    const entry = new SessionEntry(kv);
    await entry.refresh("s1", 5);
    answer = broken;
    vi.advanceTimersByTime(ENTRY_TTL_S * 1000);
    await entry.refresh("s1", 5);
    expect(entry.workerTokenHash).toBe("w-digest");
    expect(entry.unreadable).toBe(true);
    const unread = new SessionEntry(kv);
    await unread.refresh("s1", 5);
    expect(unread).toMatchObject({ unreadable: true, presence: false });
    asked.pop();
    vi.advanceTimersByTime(MISSING_ENTRY_TTL_S * 1000 - 1);
    await entry.refresh("s1", 5);
    expect(asked).toHaveLength(2);
    answer = good;
    vi.advanceTimersByTime(1);
    await entry.refresh("s1", 5);
    expect(asked).toHaveLength(3);
    expect(entry.unreadable).toBe(false);
  });

  it("ends with the entry, which goes when the session is deleted", async () => {
    let answer: string | null = JSON.stringify(ENTRY);
    const { kv } = registry(() => answer);
    const entry = new SessionEntry(kv);
    await entry.refresh("s1");
    answer = null;
    vi.advanceTimersByTime(ENTRY_TTL_S * 1000);
    await entry.refresh("s1", 5);
    expect(entry).toMatchObject({ workerTokenHash: undefined, shareTokenHash: undefined, unreadable: false });
    expect(entry).toMatchObject({ controlTokenHash: undefined, expiresAt: undefined, presence: false });
  });

  it("is asked at once after its tokens are forgotten", async () => {
    const { kv, asked } = registry(() => JSON.stringify(ENTRY));
    const entry = new SessionEntry(kv);
    await entry.refresh("s1");
    entry.forgetTokens();
    expect(entry).toMatchObject({ workerTokenHash: undefined, shareTokenHash: undefined, issuedIp: undefined });
    expect(entry.meta).toMatchObject({ owner: "user-1" });
    await entry.refresh("s1");
    expect(asked).toHaveLength(2);
    expect(entry.workerTokenHash).toBe("w-digest");
  });

  it("is asked again soon while nobody has said what the session is", async () => {
    let answer = JSON.stringify({ session_id: "s1", connected: true, owner: "mallory" });
    const { kv, asked } = registry(() => answer);
    const entry = new SessionEntry(kv);
    await entry.refresh("s1");
    expect(entry.meta).toBeUndefined();
    vi.advanceTimersByTime(MISSING_ENTRY_TTL_S * 1000);
    answer = JSON.stringify(ENTRY);
    await entry.refresh("s1");
    expect(entry.meta).toBeDefined();
    expect(asked).toHaveLength(2);
  });

  it.each(["5", '"text"', "null"])("is not what is stored there if that is %s", async (stored) => {
    let answer = JSON.stringify(ENTRY);
    const { kv, asked } = registry(() => answer);
    const entry = new SessionEntry(kv);
    await entry.refresh("s1");
    answer = stored;
    vi.advanceTimersByTime(ENTRY_TTL_S * 1000);
    await entry.refresh("s1");
    expect(entry.workerTokenHash).toBe("w-digest");
    vi.advanceTimersByTime(MISSING_ENTRY_TTL_S * 1000);
    await entry.refresh("s1");
    expect(asked).toHaveLength(3);
  });

  it("discards invalid turn settings when reading a stored entry", async () => {
    const { kv } = registry(() => JSON.stringify({ ...ENTRY, presence: "yes" }));
    const entry = new SessionEntry(kv);
    await entry.refresh("s1");
    expect(entry.turns).toEqual({});
    expect(entry.presence).toBe(false);
  });

  it("is nothing where no registry is bound", async () => {
    const entry = new SessionEntry(undefined);
    await entry.refresh("s1");
    expect(entry.meta).toBeUndefined();
    expect(entry.presence).toBe(false);
    expect(entry.unreadable).toBe(false);
  });
});
