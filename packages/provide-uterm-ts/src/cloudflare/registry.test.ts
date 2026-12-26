//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  deleteKvSession,
  type KeyPage,
  KV_REFRESH_S,
  listKeys,
  listKvSessions,
  readKvSession,
  type SessionRegistryKV,
  type UpdateKvSessionOptions,
  updateKvSession,
} from "./index.ts";

interface RegistryGolden {
  existing: Record<string, unknown>;
  updates: Array<{
    name: string;
    initial: Record<string, unknown> | null;
    kwargs: Record<string, unknown>;
    stored: Record<string, unknown> | null;
    calls: string[];
  }>;
  degradation: {
    get_failure_writes_nothing: boolean;
    corrupt_entry_is_replaced: Record<string, unknown>;
    non_object_entry_is_replaced: Record<string, unknown>;
    put_failure_left_nothing: boolean;
    delete_failure_left_it: boolean;
  };
  reads: {
    listed: Array<Record<string, unknown>>;
    one: Record<string, unknown>;
    missing: null;
    after_delete: null;
    get_failure: null;
    list_failure: unknown[];
  };
  no_binding: { get: null; list: unknown[] };
  pages: { calls: string[]; listed: string[]; page_size: number; stored: Record<string, string> };
  kv_refresh_s: number;
}

const golden = loadGolden<RegistryGolden>("cfregistry_golden.json");

/** A key-value store that records what it was asked to do. */
class FakeKV implements SessionRegistryKV {
  readonly data: Map<string, string>;
  readonly calls: string[] = [];
  readonly fail: "get" | "put" | "delete" | "list" | undefined;
  #listing: string[] | undefined;
  /** How many keys a page of a listing has. */
  pageSize = Number.POSITIVE_INFINITY;

  constructor(initial: Record<string, string> = {}, fail?: "get" | "put" | "delete" | "list") {
    this.data = new Map(Object.entries(initial));
    this.fail = fail;
  }

  /** Answer listings with these keys, whether they are there or not. */
  withListing(...keys: string[]): this {
    this.#listing = keys;
    return this;
  }

  async get(key: string): Promise<string | null> {
    this.calls.push(`get:${key}`);
    if (this.fail === "get") {
      throw new Error("kv unreachable");
    }
    return this.data.get(key) ?? null;
  }

  async put(key: string, value: string): Promise<void> {
    this.calls.push(`put:${key}`);
    if (this.fail === "put") {
      throw new Error("kv unreachable");
    }
    this.data.set(key, value);
  }

  async delete(key: string): Promise<void> {
    this.calls.push(`delete:${key}`);
    if (this.fail === "delete") {
      throw new Error("kv unreachable");
    }
    this.data.delete(key);
  }

  async list(options: { prefix: string; cursor?: string }): Promise<KeyPage> {
    this.calls.push(`list:${options.prefix}`);
    if (this.fail === "list") {
      throw new Error("kv unreachable");
    }
    const there = [...this.data.keys()].filter((key) => key.startsWith(options.prefix)).sort();
    const names = (this.#listing ?? there).map((name) => ({ name }));
    const from = Number(options.cursor ?? 0);
    const to = from + this.pageSize;
    return { keys: names.slice(from, to), ...(to < names.length && { list_complete: false, cursor: String(to) }) };
  }

  /** What is stored for one session, parsed. */
  stored(key = "session:w1"): Record<string, unknown> | null {
    const raw = this.data.get(key);
    return raw === undefined ? null : (JSON.parse(raw) as Record<string, unknown>);
  }
}

/** A store seeded with an entry, or empty. */
function kvWith(initial: Record<string, unknown> | null): FakeKV {
  return new FakeKV(initial === null ? {} : { "session:w1": JSON.stringify(initial) });
}

describe("writing a session's status", () => {
  it.each(golden.updates)("$name", async (record) => {
    const kv = kvWith(record.initial);
    await updateKvSession({ SESSION_REGISTRY: kv }, "w1", record.kwargs as unknown as UpdateKvSessionOptions);
    expect(kv.stored()).toStrictEqual(record.stored);
    expect(kv.calls).toStrictEqual(record.calls);
  });

  /** The recorded update with this name. */
  function updateCase(name: string) {
    return golden.updates.find((entry) => entry.name === name);
  }

  it("merges over what was already there", () => {
    // The tunnel API keeps credential hashes, a revoked flag, expiry and
    // one-time invites in this same key, and the Durable Object rewrites its
    // status every sixty seconds. A blind put nulled tunnel, share and
    // control auth about a minute after every worker reconnect.
    const stored = updateCase("over an existing entry")?.stored;
    expect(stored?.share_token_hash).toBe("sha256:abc");
    expect(stored?.control_token_hash).toBe("sha256:def");
    expect(stored?.share_invite_token).toBe("one-time-share");
    expect(stored?.revoked).toBe(false);
    expect(stored?.expires_at).toBe(2000.0);
  });

  it("reads the entry before writing it", () => {
    // Which is what makes the write a merge rather than an overwrite.
    expect(updateCase("over an existing entry")?.calls).toStrictEqual(["get:session:w1", "put:session:w1"]);
  });

  it("does not write what it assumes over what somebody said", () => {
    expect(golden.existing).toMatchObject({ connector_type: "telnet", visibility: "private", owner: "alice" });
    expect(updateCase("over an existing entry")?.stored).toMatchObject({
      connector_type: "telnet",
      visibility: "private",
      owner: "alice",
    });
    const stored = updateCase("a meta that nobody described")?.stored;
    expect(stored).not.toHaveProperty("visibility");
    expect(stored).not.toHaveProperty("owner");
  });

  it("asks once more whether to write", async () => {
    const kv = new FakeKV({});
    const env = { SESSION_REGISTRY: kv };
    await updateKvSession(env, "w1", { connected: true, still: () => false });
    expect(kv.data.size).toBe(0);
    await updateKvSession(env, "w1", { connected: true, still: () => true });
    expect(kv.stored()).toMatchObject({ connected: true });
  });

  it("derives the lifecycle from the connection", () => {
    expect(updateCase("a fresh session")?.stored?.lifecycle_state).toBe("running");
    expect(updateCase("disconnecting")?.stored?.lifecycle_state).toBe("stopped");
  });

  it("says whether it has to be said again", async () => {
    const say = (kv: FakeKV | undefined, options: Partial<UpdateKvSessionOptions> = {}) =>
      updateKvSession(kv === undefined ? {} : { SESSION_REGISTRY: kv }, "w1", { connected: true, ...options });
    expect(await say(undefined)).toBe(true);
    expect(await say(kvWith(null))).toBe(true);
    expect(await say(kvWith({ connected: true }), { connected: false })).toBe(true);
    expect(await say(kvWith(null), { connected: false })).toBe(true);
    expect(await say(new FakeKV({}, "get"))).toBe(false);
    expect(await say(new FakeKV({}, "put"))).toBe(false);
    // Whoever deleted the session has nothing more to say, whatever is read.
    expect(await say(new FakeKV({}, "get"), { still: () => false })).toBe(true);
    const kv = kvWith({ credentials_at: 7 });
    expect(await say(kv, { credentials_at: 8 })).toBe(false);
    expect(await say(kv, { credentials_at: 7 })).toBe(true);
    // The second time there is nothing new.
    kv.calls.length = 0;
    expect(await say(kv, { credentials_at: 7 })).toBe(true);
    expect(kv.calls).toStrictEqual(["get:session:w1"]);
  });

  it("keeps the connection flag it already had when not told one", () => {
    // A heartbeat that does not know the connection state must not report the
    // session as gone.
    expect(updateCase("inheriting the connected flag")?.stored?.connected).toBe(true);
    expect(updateCase("inheriting from an entry that has none")?.stored?.connected).toBe(false);
  });

  it("fills in what the meta did not say", () => {
    const stored = updateCase("a fresh session")?.stored;
    expect(stored?.display_name).toBe("w1");
    expect(stored?.created_at).toBe(0.0);
    expect(stored?.connector_type).toBe("unknown");
    expect(stored?.tags).toStrictEqual([]);
    expect(stored?.input_mode).toBe("hijack");
    expect(stored?.hijacked).toBe(false);
    expect(stored?.recording_enabled).toBe(true);
    expect(stored?.recording_available).toBe(false);
    expect(stored?.auto_start).toBe(false);
    expect(stored?.last_error).toBeNull();
  });

  it("treats an empty meta field as absent", () => {
    // A blank display name is not a name; falling back to the session id
    // keeps the fleet list readable.
    const stored = updateCase("a meta whose fields are empty")?.stored;
    expect(stored?.display_name).toBe("w1");
    expect(stored?.connector_type).toBe("unknown");
    expect(stored).not.toHaveProperty("visibility");
  });

  it("uses everything the meta did say", () => {
    const stored = updateCase("with everything the meta can carry")?.stored;
    expect(stored?.display_name).toBe("Session One");
    expect(stored?.created_at).toBe(1234.5);
    expect(stored?.connector_type).toBe("ssh");
    expect(stored?.tags).toStrictEqual(["x", "y"]);
    expect(stored?.owner).toBe("bob");
    expect(stored?.visibility).toBe("private");
    expect(stored?.hijacked).toBe(true);
    expect(stored?.input_mode).toBe("observe");
    expect(stored?.recording_enabled).toBe(false);
    expect(stored?.recording_available).toBe(true);
  });
});

describe("when the store misbehaves", () => {
  it("writes nothing when the read failed", async () => {
    // What cannot be read may hold the digests of a tunnel's tokens.
    const kv = new FakeKV({}, "get");
    await updateKvSession({ SESSION_REGISTRY: kv }, "w1", { connected: true });
    expect(golden.degradation.get_failure_writes_nothing).toBe(true);
    expect(kv.data.size).toBe(0);
  });

  it("goes on when the write failed", async () => {
    // KV is a network call. A status write that could not land must not take
    // the session down with it.
    const kv = new FakeKV({}, "put");
    await expect(updateKvSession({ SESSION_REGISTRY: kv }, "w1", { connected: true })).resolves.toBe(false);
    expect(golden.degradation.put_failure_left_nothing).toBe(true);
  });

  it("goes on when the delete failed", async () => {
    const kv = new FakeKV({ "session:w1": "{}" }, "delete");
    await expect(updateKvSession({ SESSION_REGISTRY: kv }, "w1", { connected: false })).resolves.toBe(true);
    await expect(deleteKvSession({ SESSION_REGISTRY: kv }, "w1")).resolves.toBeUndefined();
  });

  it("replaces an entry it cannot read", async () => {
    // Corrupt or of the wrong shape: there is nothing to merge, so the fresh
    // status stands on its own rather than the write being abandoned.
    const corrupt = new FakeKV({ "session:w1": "{not json" });
    await updateKvSession({ SESSION_REGISTRY: corrupt }, "w1", { connected: true });
    expect(corrupt.stored()).toStrictEqual(golden.degradation.corrupt_entry_is_replaced);

    const notAnObject = new FakeKV({ "session:w1": '["a list"]' });
    await updateKvSession({ SESSION_REGISTRY: notAnObject }, "w1", { connected: true });
    expect(notAnObject.stored()).toStrictEqual(golden.degradation.non_object_entry_is_replaced);

    expect(Object.hasOwn(golden.degradation.corrupt_entry_is_replaced, "share_token_hash")).toBe(false);
  });

  it("tells an entry that is none from one that is not there, and both from a failure", async () => {
    for (const nonsense of ["{not json", "7", "null", '["a list"]']) {
      await expect(readKvSession(new FakeKV({ "session:w1": nonsense }), "w1")).rejects.toThrow(SyntaxError);
    }
    await expect(readKvSession(new FakeKV({ "session:w1": "[]" }), "w1")).rejects.toThrow("no session's entry");
    expect(await readKvSession(new FakeKV({ "session:w1": "" }), "w1")).toBeUndefined();
    const failing = new FakeKV({ "session:w1": "{}" }, "get");
    await expect(readKvSession(failing, "w1")).rejects.toThrow("kv unreachable");
    expect(await listKvSessions({ SESSION_REGISTRY: failing })).toStrictEqual([]);
  });

  it("reads a listing to its end, and goes nowhere twice", async () => {
    const asked: Array<string | undefined> = [];
    const pages: Record<string, KeyPage> = {
      "": { keys: [{ name: "session:a" }], list_complete: false, cursor: "2" },
      "2": { keys: [{ name: "session:b" }], list_complete: false, cursor: "3" },
      "3": { keys: [{ name: "session:c" }], list_complete: true, cursor: "4" },
    };
    const kv = new FakeKV();
    kv.list = async ({ cursor }: { prefix: string; cursor?: string | undefined }) => {
      asked.push(cursor);
      return pages[cursor ?? ""] as KeyPage;
    };
    expect(await listKeys(kv, "session:")).toStrictEqual(["session:a", "session:b", "session:c"]);
    expect(asked).toStrictEqual([undefined, "2", "3"]);
    for (const cursor of ["3", "", undefined]) {
      asked.length = 0;
      pages["3"] = { keys: [], list_complete: false, cursor };
      expect(await listKeys(kv, "session:")).toStrictEqual(["session:a", "session:b"]);
      expect(asked).toHaveLength(3);
    }
  });

  it("returns nothing when a listing fails", async () => {
    // One unreachable store should cost the listing, not the request.
    const kv = new FakeKV({ "session:w1": "{}" }, "list");
    expect(await listKvSessions({ SESSION_REGISTRY: kv })).toStrictEqual([]);
    expect(golden.reads.list_failure).toStrictEqual([]);
  });
});

describe("reading sessions back", () => {
  /** A store holding the corpus's own entries. */
  function populated(): FakeKV {
    return new FakeKV({
      "session:w1": JSON.stringify(golden.existing),
      "session:w2": JSON.stringify({ session_id: "w2", connected: false }),
      "other:thing": JSON.stringify({ not: "a session" }),
      "session:broken": "{not json",
      "session:list": '["not an object"]',
    });
  }

  it("returns one entry as it is stored", async () => {
    // Unredacted: a Durable Object reads its own entry to bootstrap a tunnel,
    // and needs the credential material the list must not hand out.
    expect(await readKvSession(populated(), "w1")).toStrictEqual(golden.reads.one);
    expect(golden.reads.one.share_token_hash).toBe("sha256:abc");
  });

  it("returns nothing for a session that is not there", async () => {
    expect(await readKvSession(populated(), "nobody")).toBeUndefined();
  });

  it("lists every session, and only sessions", async () => {
    // The prefix is what separates session documents from everything else
    // sharing the store.
    const listed = await listKvSessions({ SESSION_REGISTRY: populated() });
    expect(listed).toStrictEqual(golden.reads.listed);
    expect(listed.map((row) => row.session_id)).toStrictEqual(["w1", "w2"]);
  });

  it("strips credential material from the listing", () => {
    // Token material and invite secrets live in the same document, because a
    // Durable Object needs them. Handing them out in a fleet listing would be
    // a long-lived credential in a response during the invite window.
    const [row] = golden.reads.listed;
    for (const secret of [
      "share_invite_token",
      "control_invite_token",
      "share_token",
      "control_token",
      "worker_token",
      "worker_token_hash",
      "share_token_hash",
      "control_token_hash",
      "share_invite_hash",
      "control_invite_hash",
    ]) {
      expect(Object.hasOwn(row as object, secret)).toBe(false);
    }
    expect(Object.hasOwn(golden.existing, "share_token_hash")).toBe(true);
  });

  it("keeps the fields that are not secrets", () => {
    const [row] = golden.reads.listed;
    expect(row?.session_id).toBe("w1");
    expect(row?.owner).toBe("alice");
    expect(row?.revoked).toBe(false);
  });

  it("steps over an entry it cannot read", async () => {
    // One corrupt document must not cost the whole listing.
    const listed = await listKvSessions({ SESSION_REGISTRY: populated() });
    expect(listed).toHaveLength(2);
  });

  it("removes an entry when asked", async () => {
    const kv = populated();
    await deleteKvSession({ SESSION_REGISTRY: kv }, "w1");
    expect(await readKvSession(kv, "w1")).toBeUndefined();
  });
});

describe("a listing", () => {
  it("names every entry, however many pages it takes", async () => {
    const { calls, listed, page_size, stored } = golden.pages;
    const kv = new FakeKV(stored);
    kv.pageSize = page_size;
    expect((await listKvSessions({ SESSION_REGISTRY: kv })).map((entry) => entry.session_id)).toEqual(listed);
    expect(kv.calls.filter((call) => call.startsWith("list:"))).toEqual(calls);
  });

  it("steps over a key the listing named but the store has lost", async () => {
    // The two are eventually consistent, so a listing can name an entry that
    // has since been deleted. That is a gap in the listing, not an error.
    const kv = new FakeKV({ "session:w1": JSON.stringify(golden.existing) }).withListing("session:w1", "session:gone");
    expect(await listKvSessions({ SESSION_REGISTRY: kv })).toHaveLength(1);
  });

  it("shows no credential of any kind, and everything else", async () => {
    const secrets = [
      ...["share_invite_token", "control_invite_token", "share_token", "control_token", "worker_token"],
      ...["worker_token_hash", "share_token_hash", "control_token_hash", "share_invite_hash", "control_invite_hash"],
    ];
    const entry = Object.fromEntries([...secrets, "expires_at"].map((name) => [name, "x"]));
    const kv = kvWith(entry);
    expect(await listKvSessions({ SESSION_REGISTRY: kv })).toStrictEqual([
      { owner: null, tenant_id: null, visibility: "private", expires_at: "x" },
    ]);
  });
});

describe("a Worker with no registry configured", () => {
  it("does nothing, quietly", async () => {
    // The registry is optional. A deployment without it should run, not fail
    // on every status write.
    await expect(updateKvSession({}, "w1", { connected: true })).resolves.toBe(true);
    await expect(deleteKvSession({}, "w1")).resolves.toBeUndefined();
    expect(await readKvSession(undefined, "w1")).toBeUndefined();
    expect(await listKeys(undefined, "session:")).toStrictEqual([]);
    expect(await listKvSessions({})).toStrictEqual([]);
    expect(golden.no_binding.get).toBeNull();
    expect(golden.no_binding.list).toStrictEqual([]);
  });
});

describe("the heartbeat interval", () => {
  it("is what the alarm reschedules on", () => {
    expect(KV_REFRESH_S).toBe(golden.kv_refresh_s);
  });
});
