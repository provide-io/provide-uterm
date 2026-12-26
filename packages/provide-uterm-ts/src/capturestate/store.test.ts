//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionDefinition } from "../server/session-status.ts";
import { must } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { type CaptureStateOptions, CaptureStateStore, NotSavedError, PREVIOUS_PER_OWNER } from "./store.ts";

vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  return { ...fs, readdirSync: vi.fn(fs.readdirSync) };
});

const DAY = 86_400;
const NOW = 100 * DAY;
/** For a test that has a whole allowance of sessions live and end: hundreds of files, on a disk that others use. */
const MANY_FILES = { timeout: 30_000 };
let home: string;
let log: ReturnType<typeof recording>;
let now: number;

beforeEach(() => {
  home = join(mkdtempSync(join(tmpdir(), "u-")), "state");
  log = recording();
  now = NOW;
});
afterEach(() => {
  for (const folder of [home, join(home, "live"), join(home, "previous")]) {
    existsSync(folder) && chmodSync(folder, 0o700);
  }
  rmSync(join(home, ".."), { recursive: true });
});

const store = (options: Partial<CaptureStateOptions> = {}) =>
  new CaptureStateStore({
    directory: home,
    persist: true,
    keepDays: 7,
    scrollbackLines: 3,
    now: () => now,
    logger: log.logger,
    ...options,
  });

const idOf = (user: string, pid = 7) => `pam-${user}-capture-${pid}-12`;
const session = (session_id: string, more: Partial<SessionDefinition> = {}): SessionDefinition => ({
  session_id,
  display_name: "a login",
  connector_type: "pty_capture",
  connector_config: { socket_path: "/run/x.sock" },
  input_mode: "open",
  auto_start: true,
  tags: [],
  recording_enabled: null,
  created_at: "2026-10-19T12:00:00Z",
  owner: null,
  tenant_id: null,
  visibility: "private",
  ephemeral: false,
  ...more,
});
const ANN = idOf("ann");
const screen = (ansi: string, ...scrollback: string[]) => ({ ansi, cols: 80, rows: 24, scrollback });
const file = (kind: string, id: string) => JSON.parse(readFileSync(join(home, kind, `${id}.json`), "utf-8"));
const names = (kind: string) => (existsSync(join(home, kind)) ? readdirSync(join(home, kind)) : []);
const ids = (kept: CaptureStateStore) => kept.previousSessions().map(({ definition }) => definition.session_id);

/** Have a session begin, show something and end. */
async function lived(kept: CaptureStateStore, definition: SessionDefinition, endedAt = now): Promise<void> {
  await kept.begin(definition);
  await kept.saveScreen(definition.session_id, screen("bye"));
  now = endedAt;
  await kept.end(definition.session_id);
}

describe("a session that exists", () => {
  it("is written down as it begins, as it changes and with what it shows", async () => {
    const kept = store();
    await kept.begin(session(ANN));
    expect(kept.has(ANN)).toBe(true);
    const begun = file("live", ANN);
    expect(begun).toMatchObject({ kind: "live", screen: null, scrollback: [], saved_at: 0, session: { owner: null } });
    expect(begun.recording_instance).toMatch(/^[0-9a-f]{32}$/);
    expect(kept.recordingInstance(ANN)).toBe(begun.recording_instance);

    await kept.saveDefinition(session(ANN, { owner: "ann:1" }));
    await kept.saveScreen(ANN, screen("deck", "a", "b", "c", "d"));
    expect(file("live", ANN)).toMatchObject({
      session: { owner: "ann:1" },
      screen: { ansi: "deck", cols: 80, rows: 24 },
      scrollback: ["b", "c", "d"],
      saved_at: NOW,
      recording_instance: begun.recording_instance,
    });
  });

  it.each([
    ["one", {}],
    [ANN, { connector_type: "pty" }],
  ])("is not kept when it is no login: %s %j", async (id, more) => {
    const kept = store();
    await kept.begin(session(id, more));
    await kept.saveDefinition(session(id));
    await kept.saveScreen(id, screen("deck"));
    await kept.end(id);
    expect(kept.has(id)).toBe(false);
    expect(kept.recordingInstance(id)).toBeUndefined();
    expect(kept.before(id)).toEqual({ scrollback: [], screen: undefined });
    kept.restored(id);
    expect(existsSync(home)).toBe(false);
  });

  it("is kept in memory alone when only what ends is asked for", async () => {
    const kept = store({ persist: false });
    expect([kept.persists, kept.keepsPrevious]).toEqual([false, true]);
    await kept.begin(session(ANN));
    expect(existsSync(home)).toBe(false);
    await kept.saveScreen(ANN, screen("bye"));
    await kept.end(ANN);
    expect(ids(kept)).toEqual([ANN]);
  });

  it("keeps no scrollback when nothing is kept of what ends", async () => {
    const kept = store({ keepDays: 0 });
    expect([kept.persists, kept.keepsPrevious, kept.scrollbackLines]).toEqual([true, false, 0]);
    await kept.begin(session(ANN));
    await kept.saveScreen(ANN, screen("deck", "a"));
    expect(file("live", ANN).scrollback).toEqual([]);
    await kept.end(ANN);
    expect([names("live"), names("previous")]).toEqual([[], []]);
  });

  it("goes on when it cannot be written, which is said", async () => {
    mkdirSync(home, { mode: 0o755 });
    chmodSync(home, 0o755);
    const kept = store();
    await kept.begin(session(ANN));
    expect(log.events("capture_state_write_failed")).toEqual([
      { session_id: ANN, error: `${home}: mode 0755, not 0700` },
    ]);
    rmSync(home, { recursive: true });
    writeFileSync(join(home, "..", "file"), "");
    const nowhere = store({ directory: join(home, "..", "file", "state") });
    await nowhere.begin(session(ANN));
    expect(log.events("capture_state_write_failed").at(-1)).toEqual({ session_id: ANN, error: "ENOTDIR" });
  });

  it("holds what it was last, whichever write is done first", async () => {
    const kept = store();
    void kept.begin(session(ANN));
    for (let i = 0; i < 20; i += 1) {
      void kept.saveScreen(ANN, screen(`${i}`));
    }
    await kept.saveScreen(ANN, screen("last"));
    expect(file("live", ANN).screen.ansi).toBe("last");
    void kept.saveScreen(ANN, screen("after"));
    await kept.end(ANN);
    expect(file("previous", ANN).screen.ansi).toBe("after");
    expect(names("live")).toEqual([]);
  });
});

describe("a restart", () => {
  it("finds each session as it was", async () => {
    const first = store();
    await first.begin(session(ANN, { tenant_id: "acme" }));
    await first.saveScreen(ANN, screen("deck", "old"));
    writeFileSync(join(home, "live", ".tmp-1"), "half");
    writeFileSync(join(home, "live", "README"), "");
    writeFileSync(join(home, "live", "bad.json"), "{");

    const second = store();
    const [record, ...others] = await second.loadLive();
    expect(others).toEqual([]);
    expect(names("live")).toEqual(["README", "bad.json", `${ANN}.json`]);
    expect(log.events("capture_state_file_ignored")).toEqual([
      { path: join(home, "live", "bad.json"), error: "not an object" },
    ]);
    expect(log.events("capture_state_keys_ignored")).toEqual([]);

    second.adopt(must(record, "a session"));
    expect(second.recordingInstance(ANN)).toBe(first.recordingInstance(ANN));
    const drawn = { scrollback: ["old"], screen: { ansi: "deck", cols: 80, rows: 24 } };
    expect(second.before(ANN)).toEqual(drawn);
    // Until a connector is up that was given it.
    expect(second.before(ANN)).toEqual(drawn);
    second.restored(ANN);
    expect(second.before(ANN)).toEqual({ scrollback: ["old"], screen: undefined });
  });

  it("says what a newer build wrote and it does not know", async () => {
    await store().begin(session(ANN));
    const path = join(home, "live", `${ANN}.json`);
    const newer = file("live", ANN);
    writeFileSync(path, JSON.stringify({ ...newer, session: { ...newer.session, b: 1, a: 2 } }));
    expect(await store().loadLive()).toHaveLength(1);
    expect(log.events("capture_state_keys_ignored")).toEqual([{ path, keys: ["a", "b"] }]);
  });

  it("does without what it cannot read", async () => {
    expect(await store().loadLive()).toEqual([]);
    expect(log.lines).toEqual([]);
    await store().begin(session(ANN));
    const path = join(home, "live");
    chmodSync(path, 0o755);
    expect(await store().loadLive()).toEqual([]);
    chmodSync(path, 0o000);
    expect(await store().loadLive()).toEqual([]);
    chmodSync(path, 0o700);
    expect(log.events("capture_state_dir_ignored")).toEqual([
      { path, error: "mode 0755, not 0700" },
      { path, error: "mode 0000, not 0700" },
    ]);
    vi.mocked(readdirSync).mockImplementationOnce(() => {
      throw Object.assign(new Error("no"), { code: "EIO" });
    });
    expect(await store().loadLive()).toEqual([]);
    expect(log.events("capture_state_dir_ignored").at(-1)).toEqual({ path, error: "cannot list: EIO" });
  });
});

describe("a session that ended", () => {
  it("leaves its last screen, listed without it", async () => {
    const kept = store();
    await kept.begin(session(ANN, { owner: "ann:1" }));
    await kept.saveScreen(ANN, screen("bye", "a"));
    now += 5;
    await kept.end(ANN);
    expect(kept.has(ANN)).toBe(false);
    expect(file("previous", ANN)).toMatchObject({ kind: "previous", ended_at: NOW + 5, saved_at: NOW });
    expect(names("live")).toEqual([]);
    const listed = { endedAt: NOW + 5, screen: { ansi: "", cols: 80, rows: 24 }, scrollback: [] };
    expect(kept.previousSummary(ANN)).toMatchObject(listed);
    expect(await kept.previousSession(ANN)).toMatchObject({ screen: { ansi: "bye" }, scrollback: ["a"] });
    expect(await kept.previousSession("one")).toBeUndefined();

    const second = store();
    await second.loadPrevious();
    expect(second.previousSessions()).toEqual([expect.objectContaining(listed)]);
  });

  it("leaves nothing when it never showed anything", async () => {
    const kept = store();
    await kept.begin(session(ANN));
    await kept.end(ANN);
    expect([ids(kept), names("live"), names("previous")]).toEqual([[], [], []]);
  });

  it("is gone for good when it cannot be written", async () => {
    const kept = store();
    await kept.begin(session(ANN));
    await kept.saveScreen(ANN, screen("bye"));
    mkdirSync(join(home, "previous"), { mode: 0o755 });
    chmodSync(join(home, "previous"), 0o755);
    await kept.end(ANN);
    expect([ids(kept), names("live")]).toEqual([[], []]);
  });

  it("ended when its screen was last saved, if its login was found gone", async () => {
    await store().begin(session(ANN));
    await store().begin(session(idOf("bob")));
    const kept = store();
    const [ann, bob] = await kept.loadLive();
    const shown = { ansi: "bye", cols: 80, rows: 24 };
    await kept.endRecord({ ...must(ann, "ann"), screen: shown, savedAt: NOW - 7 * DAY });
    await kept.endRecord({ ...must(bob, "bob"), screen: shown, savedAt: NOW - 7 * DAY - 1 });
    // One that ended longer ago than is kept leaves nothing.
    expect(kept.previousSessions()).toEqual([expect.objectContaining({ endedAt: NOW - 7 * DAY })]);
    expect([names("live"), names("previous")]).toEqual([[], [`${ANN}.json`]]);
  });

  it("is kept for so many days", async () => {
    const kept = store();
    await lived(kept, session(ANN), NOW + 1);
    await lived(kept, session(idOf("bob")), NOW + 2);
    now = NOW + 7 * DAY + 1;
    kept.prune();
    // The last to end comes first.
    expect(ids(kept)).toEqual([idOf("bob"), ANN]);
    now += 1;
    kept.prune();
    expect(ids(kept)).toEqual([idOf("bob")]);
    expect(names("previous")).toEqual([`${idOf("bob")}.json`]);
    now += 1;
    const second = store();
    await second.loadPrevious();
    expect([ids(second), names("previous")]).toEqual([[], []]);
  });

  it("is one of so many of its owner, or of its user, in its tenant", MANY_FILES, async () => {
    const kept = store();
    for (let pid = 1; pid <= PREVIOUS_PER_OWNER; pid += 1) {
      await lived(kept, session(idOf("ann", pid)), NOW + pid);
    }
    await lived(kept, session(idOf("bob")));
    await lived(kept, session(idOf("ann", 101), { owner: "ann" }));
    await lived(kept, session(idOf("ann", 102), { tenant_id: "acme" }));
    await lived(kept, session(idOf("ann", 103), { owner: "ann", tenant_id: "acme" }));
    expect(ids(kept)).toHaveLength(PREVIOUS_PER_OWNER + 4);
    expect(ids(kept).at(-1)).toBe(idOf("ann", 1));

    await lived(kept, session(idOf("ann", 104)));
    expect(ids(kept)).toHaveLength(PREVIOUS_PER_OWNER + 4);
    expect(ids(kept).at(-1)).toBe(idOf("ann", 2));
    expect(names("previous")).not.toContain(`${idOf("ann", 1)}.json`);
  });

  it("goes by its id when another ended with it", async () => {
    const kept = store();
    await lived(kept, session(idOf("bob")));
    await lived(kept, session(ANN));
    await lived(kept, session(idOf("cy")));
    expect(ids(kept)).toEqual([ANN, idOf("bob"), idOf("cy")]);
  });

  it("stays when its file cannot be removed, which is said", async () => {
    const kept = store();
    await lived(kept, session(ANN));
    chmodSync(join(home, "previous"), 0o500);
    now += 8 * DAY;
    kept.prune();
    expect(ids(kept)).toEqual([]);
    expect(log.events("capture_state_remove_failed")).toEqual([
      { path: join(home, "previous", `${ANN}.json`), error: "EACCES" },
    ]);
  });
});

describe("changing one that ended", () => {
  it("keeps what it showed", async () => {
    const kept = store();
    await lived(kept, session(ANN));
    const changed = await kept.updatePrevious(ANN, { owner: "ann:1", visibility: "operator" });
    expect(changed).toMatchObject({ definition: { owner: "ann:1", visibility: "operator" }, screen: { ansi: "" } });
    expect(kept.previousSummary(ANN)).toBe(changed);
    expect(file("previous", ANN)).toMatchObject({ session: { owner: "ann:1" }, screen: { ansi: "bye" } });
  });

  it("does one change after another", async () => {
    const kept = store();
    await lived(kept, session(ANN));
    await Promise.all([
      kept.updatePrevious(ANN, { owner: "ann:1" }),
      kept.updatePrevious(ANN, { visibility: "public" }),
    ]);
    expect(kept.previousSummary(ANN)?.definition).toMatchObject({ owner: "ann:1", visibility: "public" });
  });

  it("finds none that nobody kept, and forgets one whose file is gone", async () => {
    const kept = store();
    expect(await kept.updatePrevious("one", { owner: "ann:1" })).toBeUndefined();
    await lived(kept, session(ANN));
    rmSync(join(home, "previous", `${ANN}.json`));
    expect(await kept.previousSession(ANN)).toBeUndefined();
    expect(ids(kept)).toEqual([ANN]);
    expect(await kept.updatePrevious(ANN, { owner: "ann:1" })).toBeUndefined();
    expect(ids(kept)).toEqual([]);
  });

  it("says that it was not written, and leaves it as it was", async () => {
    const kept = store();
    await lived(kept, session(ANN));
    chmodSync(join(home, "previous"), 0o500);
    await expect(kept.updatePrevious(ANN, { owner: "ann:1" })).rejects.toThrow(NotSavedError);
    expect(kept.previousSummary(ANN)?.definition.owner).toBeNull();
    chmodSync(join(home, "previous"), 0o700);
    expect(await kept.updatePrevious(ANN, { owner: "ann:1" })).toBeDefined();
  });

  it("drops it when its new owner has enough that are newer", MANY_FILES, async () => {
    const kept = store();
    await lived(kept, session(ANN));
    for (let pid = 1; pid <= PREVIOUS_PER_OWNER; pid += 1) {
      await lived(kept, session(idOf("bob", pid), { owner: "bob" }), NOW + pid);
    }
    expect(await kept.updatePrevious(ANN, { owner: "bob" })).toBeUndefined();
    expect(names("previous")).toHaveLength(PREVIOUS_PER_OWNER);
  });
});
