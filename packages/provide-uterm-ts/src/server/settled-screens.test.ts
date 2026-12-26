//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The screens that a recording takes of a session nobody reads, as the reference takes them. */

import { expect, it } from "vitest";
import { PatternDetector } from "../annotation/index.ts";
import { RECORDED_SCREEN_SETTLE_S as SETTLE } from "../defaults/index.ts";
import { InMemoryRecordingStore } from "../recording/index.ts";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { recording as logging } from "../testing/recording-logger.ts";
import { recordingSettingsFrom, SessionRecording } from "./session-recording.ts";

const INTERVAL = 1;

/** A recording whose session shows `screens`, one after the other, an error for one that cannot be taken. */
async function watched(screens: (string | Error)[], settings: Record<string, unknown> = {}, isRecorded = true) {
  const clock = { now: 100 };
  const store = new InMemoryRecordingStore();
  const log = logging();
  const section = { ...(SERVER_CONFIG_DEFAULTS.recording as object), screen_interval_s: INTERVAL, ...settings };
  const recording = new SessionRecording("s1", store, recordingSettingsFrom(section), {
    mono: () => clock.now,
    logger: log.logger,
    detector: new PatternDetector(),
  });
  await recording.start(isRecorded);
  let taken = 0;
  return {
    clock,
    recording,
    log,
    prints: (data = "x") => recording.logOutbound({ type: "term", data }),
    look: () =>
      recording.logSettledScreen(async () => {
        const screen = screens[taken];
        taken += 1;
        if (typeof screen !== "string") {
          throw screen;
        }
        return { type: "snapshot", screen };
      }),
    taken: () => taken,
    entries: async (event: string) => {
      await recording.flush();
      return (await store.getEntries("s1", { event })).map(({ data }) => data as Record<string, unknown>);
    },
    recorded: async () => {
      await recording.flush();
      return (await store.getEntries("s1", { event: "read" })).map(({ data }) => (data as { screen?: string }).screen);
    },
  };
}

it("is taken once a burst of output has settled", async () => {
  const { clock, prints, look, recorded, taken } = await watched(["painted"]);
  await look();
  await prints();
  await look();
  clock.now += SETTLE / 2;
  await prints();
  await look();
  clock.now += SETTLE - 0.01;
  await look();
  expect(taken()).toBe(0);
  clock.now += 0.02;
  await look();
  await look();
  expect(await recorded()).toEqual(["painted"]);
  expect(taken()).toBe(1);
});

it("is taken once an interval when output never stops", async () => {
  const { clock, prints, look, recorded } = await watched(["first", "second"]);
  for (let i = 0; i < 10; i += 1) {
    await prints();
    await look();
    clock.now += SETTLE;
  }
  expect(await recorded()).toEqual(["first", "second"]);
});

it("is never closer to the last one than the interval", async () => {
  const { clock, prints, look, recorded } = await watched(["one", "two"]);
  await prints();
  clock.now += SETTLE;
  await look();
  await prints();
  clock.now += INTERVAL - 0.01;
  await look();
  expect(await recorded()).toEqual(["one"]);
  clock.now += 0.02;
  await look();
  expect(await recorded()).toEqual(["one", "two"]);
});

it("is not recorded again when it is like the last one", async () => {
  const { clock, prints, look, recorded, taken } = await watched(["same", "same", "other"]);
  for (let i = 0; i < 2; i += 1) {
    await prints();
    clock.now += INTERVAL;
    await look();
  }
  // Nor looked at until something is printed.
  clock.now += INTERVAL;
  await look();
  expect(taken()).toBe(2);
  expect(await recorded()).toEqual(["same"]);
});

it("is not owed for what a viewer has read", async () => {
  const { clock, recording, prints, look, recorded, taken } = await watched([]);
  await prints();
  await recording.logOutbound({ type: "snapshot", screen: "read by a viewer" });
  clock.now += INTERVAL * 2;
  await look();
  expect(await recorded()).toEqual(["read by a viewer"]);
  expect(taken()).toBe(0);
});

it.each([
  ["none is asked for", { screen_interval_s: 0 }, true],
  ["nothing is recorded", {}, false],
  ["the recording is full", { max_bytes: 1 }, true],
])("is not taken when %s", async (_why, settings, isRecorded) => {
  const { clock, prints, look, taken } = await watched([], settings, isRecorded);
  await prints();
  clock.now += INTERVAL * 2;
  await look();
  expect(taken()).toBe(0);
});

it("is tried again an interval on when it cannot be taken, and says why without secrets", async () => {
  const { clock, prints, look, recorded, log, taken } = await watched([
    new Error("refused with password=hunter2"), // pragma: allowlist secret
    "back",
  ]);
  await prints();
  clock.now += INTERVAL;
  await look();
  clock.now += INTERVAL - 0.01;
  await look();
  expect(taken()).toBe(1);
  clock.now += 0.02;
  await look();
  expect(await recorded()).toEqual(["back"]);
  expect(log.lines).toEqual([
    {
      level: "warn",
      event: "hosted_session_settled_screen_failed",
      fields: { session_id: "s1", error: expect.stringContaining("refused with") },
    },
  ]);
  expect(JSON.stringify(log.lines)).not.toContain("hunter2");
});

it("is not annotated, as its output was", async () => {
  const { clock, recording, prints, look, entries, recorded } = await watched(["$ sudo rm -rf /"]);
  await prints();
  clock.now += INTERVAL;
  await look();
  expect(await recorded()).toEqual(["$ sudo rm -rf /"]);
  expect(await entries("annotation")).toEqual([]);
  await recording.logOutbound({ type: "snapshot", screen: "$ sudo ls" });
  expect(await entries("annotation")).not.toEqual([]);
});
