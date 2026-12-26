//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What `uterm-ts watch` keeps, and what its keys do. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { HttpFrames, type Key, type Layout, MAX_EXCHANGES, MAX_KEPT_BYTES, WatchModel } from "./watch-model.ts";

const { frames: FRAMES } = loadGolden<{
  frames: { name: string; messages: string[]; read: Record<string, unknown>[][] }[];
}>("watch_golden.json");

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
  it.each(FRAMES)("is found: $name", ({ messages, read }) => {
    const frames = new HttpFrames();
    expect(messages.map((message) => frames.read(message))).toEqual(read);
  });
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
