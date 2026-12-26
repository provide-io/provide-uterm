//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What `uterm-ts watch` keeps, and what its keys do. */

import { describe, expect, it } from "vitest";
import { encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import { HttpFrames, type Key, type Layout, MAX_EXCHANGES, MAX_KEPT_BYTES, WatchModel } from "./watch-model.ts";

const request = (id: string, method = "GET", more = {}) => ({
  _channel: "http",
  type: "http_req",
  id,
  method,
  url: "/",
  ...more,
});

function watched(...frames: Record<string, unknown>[]): WatchModel {
  const model = new WatchModel("t", "horizontal");
  for (const frame of frames) {
    model.frame(frame);
  }
  return model;
}

function press(model: WatchModel, ...keys: Key[]): void {
  for (const key of keys) {
    model.key(key);
  }
}

describe("what is said about HTTP", () => {
  it("is found among everything else a viewer gets", () => {
    const frames = new HttpFrames();
    const first = request("1", "GET", { url: "/→/ü" });
    const other = encodeControlFrame({ _channel: "term", type: "snapshot" });
    const text = `noise${encodeControlFrame(first)}gap${other}${encodeTerminalData("\x10")}${encodeControlFrame(request("2"))}`;
    expect(frames.read(text)).toEqual([first, request("2")]);
    // In two messages, too.
    expect(frames.read(text.slice(0, 40))).toEqual([]);
    expect(frames.read(text.slice(40))).toEqual([first, request("2")]);
  });

  it.each(["\x10\x02zzzzzzzz:{}", "\x10\x0200000002:[]", "\x10\x0200000004:nope", "\x10x"])(
    "is not looked for in %j, but in what follows",
    (broken) => {
      const frames = new HttpFrames();
      expect(frames.read(broken)).toEqual([]);
      expect(frames.read(encodeControlFrame(request("1")))).toEqual([request("1")]);
    },
  );
});

describe("the exchanges", () => {
  it("get the answer that names them, the latest first", () => {
    const model = watched(
      request("a"),
      request("b"),
      request("a", "PUT", { headers: null, body_b64: 5 }),
      {
        type: "http_res",
        id: "a",
        status: 204.7,
        status_text: "No Content",
        duration_ms: 1.5,
        body_size: "x",
        body_truncated: 1,
        body_binary: true,
        headers: { B: "1", A: 2, C: null },
      },
      { type: "http_res", id: "none", status: 500 },
      { type: "other" },
      {},
    );
    expect(model.requests).toBe(3);
    const [first, second, third] = model.shown();
    expect([first?.answer, second?.answer]).toEqual([undefined, undefined]);
    expect(third).toEqual({
      id: "a",
      method: "PUT",
      url: "/",
      request: { headers: [], body: "5", size: 0, truncated: false, binary: false },
      answer: {
        headers: [
          ["B", "1"],
          ["A", "2"],
          ["C", ""],
        ],
        body: "",
        size: 0,
        truncated: false,
        binary: true,
        status: 204,
        text: "No Content",
        durationMs: 1.5,
      },
    });
  });

  it("are forgotten once there are too many, and the one looked at stays", () => {
    const model = watched();
    for (let n = 0; n < MAX_EXCHANGES; n += 1) {
      model.frame(request(String(n), n === 1 ? "PUT" : "GET"));
    }
    press(model, "filter", "down");
    expect(model.selected()?.id).toBe("2");
    model.frame(request("new"));
    expect(model.selected()?.id).toBe("2");
    // This one is not among those that are shown.
    model.frame(request("newer"));
    expect(model.selected()?.id).toBe("2");
    expect([model.cursor, model.requests]).toEqual([0, MAX_EXCHANGES + 2]);
    press(model, ..."1234567".split("").map((): Key => "filter"));
    expect(model.shown()).toHaveLength(MAX_EXCHANGES);
  });

  it("are forgotten once they are too large, answers included", () => {
    const large = { headers: { h: "x".repeat(MAX_KEPT_BYTES / 2) } };
    const model = watched(request("1"), request("2", "GET", large), request("3"));
    model.frame({ type: "http_res", id: "3", ...large });
    expect(model.shown().map(({ id }) => id)).toEqual(["3"]);
    // An answer that takes the place of another counts once.
    for (let n = 0; n < 5; n += 1) {
      model.frame({ type: "http_res", id: "3", ...large });
    }
    expect(model.shown()).toHaveLength(1);
  });
});

describe("the keys", () => {
  it("change the layout", () => {
    const model = watched();
    const seen: Layout[] = [];
    for (let n = 0; n < 3; n += 1) {
      model.key("layout");
      seen.push(model.layout);
    }
    expect(seen).toEqual(["vertical", "modal", "horizontal"]);
  });

  it("move among the requests, and leave some out", () => {
    const model = watched(request("1"), request("2", "POST"), request("3"));
    press(model, "up", "down", "down", "down");
    expect(model.selected()?.id).toBe("3");
    model.key("filter");
    // Where it was there is nothing any more.
    expect([model.filter, model.selected()?.id]).toEqual(["GET", "1"]);
    press(model, "down");
    expect(model.selected()?.id).toBe("3");
    press(model, "up");
    const seen = [model.filter];
    for (let n = 0; n < 7; n += 1) {
      model.key("filter");
      seen.push(model.filter);
      expect(model.selected() === undefined).toBe(model.shown().length === 0);
    }
    expect(seen).toEqual(["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", ""]);
  });

  it("do nothing where there is nothing", () => {
    const model = watched();
    press(model, "down", "up", "enter", "filter");
    expect([model.cursor, model.selected(), model.details(), model.alone()]).toEqual([
      0,
      undefined,
      undefined,
      undefined,
    ]);
  });

  it("open the details on their own in the modal layout only, and move in them there", () => {
    const model = watched(request("1"), request("2"));
    model.key("enter");
    expect(model.alone()).toBeUndefined();
    press(model, "layout", "layout", "enter");
    const lines = model.alone();
    expect(lines?.[0]).toBe("GET /");
    // Not made again for every key, but for an answer.
    expect(model.alone()).toBe(lines);
    press(model, "up", ...Array.from({ length: 50 }, (): Key => "down"));
    expect([model.scroll, model.cursor]).toEqual([(lines?.length ?? 0) - 1, 0]);
    model.key("up");
    expect(model.scroll).toBe((lines?.length ?? 0) - 2);
    model.frame({ type: "http_res", id: "1", status: 200, status_text: "OK" });
    expect(model.alone()?.[1]).toBe("200 OK — 0ms");
    press(model, "escape", "down", "enter");
    expect([model.selected()?.id, model.scroll, model.alone()?.length]).toEqual(["2", 0, lines?.length]);
  });

  it("end it", () => {
    const model = watched();
    expect(model.over).toBe(false);
    model.key("quit");
    expect(model.over).toBe(true);
  });
});
