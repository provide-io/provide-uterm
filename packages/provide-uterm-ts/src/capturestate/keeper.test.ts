//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { beforeEach, describe, expect, it, vi } from "vitest";
import { recording } from "../testing/recording-logger.ts";
import { keeperOf, ScreenKeeper } from "./keeper.ts";
import type { CaptureStateStore, KeptScreen } from "./store.ts";

let saved: string[];
let mono: number;
let shows: string;
let restored: number;
let before: ReturnType<CaptureStateStore["before"]>;
let writing: Promise<void>;
beforeEach(() => {
  saved = [];
  mono = 100;
  shows = "deck";
  restored = 0;
  before = { scrollback: ["old"], screen: undefined };
  writing = Promise.resolve();
});

const store = {
  scrollbackLines: 9,
  has: (id: string) => id === "one",
  before: () => before,
  restored: () => {
    restored += 1;
  },
  saveScreen: (id: string, { ansi, cols, rows, scrollback }: KeptScreen) => {
    saved.push(`${id} ${ansi} ${cols}x${rows} ${scrollback}`);
    return writing;
  },
} as unknown as CaptureStateStore;

const connector = () => ({
  keepScrollback: vi.fn(),
  restoreScreen: vi.fn(),
  scrollback: () => ["a", "b"],
  getSnapshot: async (): Promise<Record<string, unknown>> => ({ screen: shows, cols: 80, rows: 24 }),
});
const log = recording();
const keeper = (of = connector()) => new ScreenKeeper(store, "one", of, { mono: () => mono, logger: log.logger });
const settled = () => new Promise((resolve) => setImmediate(resolve));

describe("a connector that is to start", () => {
  it("begins with the rows there were, and after a restart with the screen", async () => {
    const first = connector();
    keeper(first).started();
    expect(first.keepScrollback.mock.calls).toEqual([[9, ["old"]]]);
    expect(first.restoreScreen).not.toHaveBeenCalled();
    expect(restored).toBe(1);

    before = { scrollback: [], screen: { ansi: "deck", cols: 70, rows: 20 } };
    const second = connector();
    const kept = keeper(second);
    expect(second.restoreScreen.mock.calls).toEqual([["deck", 70, 20]]);
    // It shows what was saved already.
    mono += 5;
    kept.noteOutput();
    mono += 5;
    kept.saveIfDue();
    await settled();
    expect(saved).toEqual([]);
  });

  it("is kept when its session is, and when it can", () => {
    expect(keeperOf(store, "one", connector())).toBeInstanceOf(ScreenKeeper);
    expect(keeperOf(store, "two", connector())).toBeUndefined();
    expect(keeperOf(undefined, "one", connector())).toBeUndefined();
    expect(keeperOf(store, "one", { getSnapshot: connector().getSnapshot })).toBeUndefined();
  });
});

describe("the screen", () => {
  it("is saved once output rests, once for each that it shows", async () => {
    const kept = keeper();
    kept.saveIfDue();
    kept.noteOutput();
    kept.saveIfDue();
    await settled();
    expect(saved).toEqual([]);
    for (const screen of ["deck", "deck", "two"]) {
      shows = screen;
      kept.noteOutput();
      mono += 1;
      kept.saveIfDue();
      await settled();
    }
    expect(saved).toEqual(["one deck 80x24 a,b", "one two 80x24 a,b"]);
  });

  it("is not waited for, and not saved again meanwhile", async () => {
    let done!: () => void;
    writing = new Promise((resolve) => {
      done = resolve;
    });
    const kept = keeper();
    for (const screen of ["one", "two"]) {
      shows = screen;
      kept.noteOutput();
      mono += 2;
      kept.saveIfDue();
      await settled();
    }
    expect(saved).toEqual(["one one 80x24 a,b"]);
    const last = kept.saveNow();
    await settled();
    expect(saved).toHaveLength(1);
    done();
    await last;
    expect(saved).toEqual(["one one 80x24 a,b", "one two 80x24 a,b"]);
    kept.noteOutput();
    shows = "three";
    mono += 2;
    kept.saveIfDue();
    await settled();
    expect(saved).toHaveLength(3);
  });

  it("is saved at the end, whether or not it is due or new", async () => {
    const kept = keeper();
    await kept.saveNow();
    await kept.saveNow();
    expect(saved).toHaveLength(2);
  });

  it("may be missing once, which is said without what it quotes", async () => {
    const broken = connector();
    broken.getSnapshot = () => Promise.reject(new Error("what was typed"));
    const kept = keeper(broken);
    await kept.saveNow();
    expect(saved).toEqual([]);
    expect(log.events("capture_state_screen_failed")).toEqual([{ session_id: "one", error: "Error" }]);
    // Not asked again at once.
    broken.getSnapshot = connector().getSnapshot;
    kept.noteOutput();
    mono += 0.9;
    kept.saveIfDue();
    await settled();
    expect(saved).toEqual([]);
    mono += 0.1;
    kept.saveIfDue();
    await settled();
    expect(saved).toHaveLength(1);
  });

  it("goes by the clock that only goes forward", async () => {
    const kept = new ScreenKeeper(store, "one", connector());
    kept.noteOutput();
    await vi.waitFor(async () => {
      kept.saveIfDue();
      await settled();
      expect(saved).toHaveLength(1);
    });
  });
});
