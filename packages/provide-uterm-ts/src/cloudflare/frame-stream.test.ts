//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { encodeControlFrame } from "../control-channel/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { FrameProtocolError, type MessageLimits, parseStream } from "./index.ts";

type Answer = { frames?: Array<Record<string, unknown>>; error?: string };

interface FramesGolden {
  now: number;
  limits: { max_ws_message_bytes: number; max_input_chars: number };
  streams: Array<{ name: string; raw: string; limits: Partial<MessageLimits>; browser: Answer; worker?: Answer }>;
}

const golden = loadGolden<FramesGolden>("cfframes_golden.json");

/** What this port makes of a message, as the corpus writes it. */
function parse(raw: string, dataType: "input" | "term", limits: Partial<MessageLimits> = {}): Answer {
  try {
    const frames = parseStream(raw, dataType, { ...golden.limits, ...limits }, golden.now);
    // As it goes on the wire, which is where a number kept exact is plain again.
    return { frames: JSON.parse(JSON.stringify(frames)) };
  } catch (error) {
    expect(error).toBeInstanceOf(FrameProtocolError);
    return { error: (error as Error).message };
  }
}

describe("what a session makes of a message", () => {
  it.each(golden.streams)("from a browser: $name", ({ raw, limits, browser }) => {
    expect(parse(raw, "input", limits)).toEqual(browser);
  });

  it.each(golden.streams.filter(({ worker }) => worker !== undefined))(
    "from a worker: $name",
    ({ raw, limits, worker }) => {
      expect(parse(raw, "term", limits)).toEqual(worker);
    },
  );

  it.each([["soon"], [null], [[1]], [{}]])("refuses a frame whose time is %j", (ts) => {
    expect(parse(encodeControlFrame({ type: "ping", ts }), "input")).toEqual({ error: "invalid frame timestamp" });
  });

  it("reads a time that is true as one, as Python does", () => {
    expect(parse(encodeControlFrame({ type: "ping", ts: true }), "input").frames).toEqual([{ type: "ping", ts: 1 }]);
  });

  it.each([
    ["3.0", 3],
    ["9007199254740993", 9007199254740992],
  ])("reads the time %s of a frame whose numbers are kept exact", (written, ts) => {
    const raw = `{"type":"presence_update","ts":${written}}`;
    const framed = `\x10\x02${raw.length.toString(16).padStart(8, "0")}:${raw}`;
    expect(parseStream(framed, "input", golden.limits, golden.now)).toEqual([{ type: "presence_update", ts }]);
  });

  it("refuses a lease that has no readable end", () => {
    const frame = { type: "hijack_state", ts: 1, lease_expires_at: "soon" };
    expect(parse(encodeControlFrame(frame), "term")).toEqual({ error: "invalid lease expiry" });
  });

  it("does not let a frame carry a prototype with it", () => {
    const raw = '{"type":"http_action","ts":1,"__proto__":{"admin":true}}';
    const framed = `\x10\x02${raw.length.toString(16).padStart(8, "0")}:${raw}`;
    const [frame] = parseStream(framed, "input", golden.limits, golden.now);
    expect((frame as Record<string, unknown>).admin).toBeUndefined();
    expect(Object.getPrototypeOf(frame)).toBe(Object.prototype);
  });
});
