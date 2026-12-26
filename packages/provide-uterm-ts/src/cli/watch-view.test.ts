//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What `uterm-ts watch` draws. */

import { describe, expect, it } from "vitest";
import { charWidth } from "../vt/index.ts";
import { type Key, type Layout, WatchModel } from "./watch-model.ts";
import { cut, detailLines, render } from "./watch-view.ts";

function viewed(layout: Layout, ...frames: Record<string, unknown>[]): WatchModel {
  const model = new WatchModel("tunXYZ", layout);
  model.connected = true;
  for (const frame of frames) {
    model.frame(frame);
  }
  return model;
}

const TRAFFIC = [
  { type: "http_req", id: "1", method: "GET", url: "/api/health", headers: { Host: "x" } },
  { type: "http_req", id: "2", method: "POST", url: "/api/data" },
  {
    type: "http_res",
    id: "1",
    status: 200,
    status_text: "OK",
    duration_ms: 12,
    body_size: 2048,
    headers: { "Content-Type": "text/plain" },
  },
];

describe("the view", () => {
  it("shows the requests, the one looked at in full, and how it stands", () => {
    const model = viewed("horizontal", ...TRAFFIC);
    model.columns = 100;
    expect(render(model)).toEqual([
      "uterm watch — tunXYZ",
      "  Method  URL                                      Status Dur      Size",
      "> GET     /api/health                              200    12ms     2.0KB",
      "  POST    /api/data                                ...    -        -",
      "",
      "GET /api/health",
      "200 OK — 12ms",
      "",
      "Request Headers",
      "  Host: x",
      "",
      "Response Headers",
      "  Content-Type: text/plain",
      " tunXYZ  Connected  2 requests  layout=horizontal  filter=ALL  [l]ayout [f]ilter [q]uit",
    ]);
  });

  it("says so when there is nothing", () => {
    const model = new WatchModel("t", "horizontal");
    model.key("filter");
    model.columns = 200;
    const status = "0 requests  layout=horizontal  filter=GET  [l]ayout [f]ilter [q]uit";
    expect(render(model).slice(2)).toEqual([
      "  (no requests)",
      "",
      "(select a request)",
      ` t  Disconnected  ${status}`,
    ]);
    model.trouble = "refused\x1b[2J";
    expect(render(model).at(-1)).toBe(` t  Disconnected (refused\ufffd[2J)  ${status}`);
  });

  it("has the details beside the requests in the vertical layout", () => {
    const model = viewed("vertical", ...TRAFFIC);
    model.columns = 120;
    model.rows = 10;
    expect(render(model)).toEqual([
      "uterm watch — tunXYZ",
      "  Method  URL                       Status Dur      Size     │ GET /api/health",
      "> GET     /api/health               200    12ms     2.0KB    │ 200 OK — 12ms",
      "  POST    /api/data                 ...    -        -        │",
      "                                                             │ Request Headers",
      "                                                             │   Host: x",
      "                                                             │",
      "                                                             │ Response Headers",
      "                                                             │   Content-Type: text/plain",
      " tunXYZ  Connected  2 requests  layout=vertical  filter=ALL  [l]ayout [f]ilter [q]uit",
    ]);
    model.rows = 5;
    expect(render(model)).toHaveLength(5);
    expect(render(model)[1]).toContain("│ GET /api/health");
  });

  it("is of the requests or of one of them in the modal layout", () => {
    const [one, two, answer] = TRAFFIC;
    const model = viewed(
      "modal",
      { ...one },
      { ...two },
      {
        ...answer,
        body_b64: Buffer.from("line 1\r\n\tline 2").toString("base64"),
      },
    );
    expect(render(model).join("\n")).not.toContain("Host: x");
    model.key("enter");
    const open = render(model);
    expect(open[0]).toBe("GET /api/health");
    expect(open.slice(-4)).toEqual(["Response Body", "line 1", "    line 2", " [j] down [k] up [esc] back [q]uit"]);
    model.rows = 3;
    model.key("down");
    expect(render(model)).toEqual(["200 OK — 12ms", "", " [j] down [k] up [esc] back [q]uit"]);
  });

  it.each(["horizontal", "vertical", "modal"] as const)("keeps the one looked at in sight, %s", (layout) => {
    const model = viewed(
      layout,
      ...Array.from({ length: 100 }, (_, n) => ({ type: "http_req", id: String(n), method: "GET", url: `/${n}` })),
    );
    for (const rows of [5, 10, 24, 200]) {
      model.rows = rows;
      model.cursor = 0;
      for (let n = 0; n < 70; n += 1) {
        const lines = render(model);
        expect(lines.some((line) => line.startsWith("> ") && line.includes(` /${n} `))).toBe(true);
        expect(lines.at(-1)).toContain(" tunXYZ");
        expect(lines.length).toBeLessThanOrEqual(rows);
        model.key("down");
      }
    }
  });

  it("cannot be driven by what a request says, and fits, whatever happens", () => {
    // Always the same steps, by a generator of its own.
    let state = 1;
    const below = (limit: number): number => {
      state = (state * 48_271) % 2_147_483_647;
      return state % limit;
    };
    const oneOf = <T>(all: readonly T[]): T => all[below(all.length)] as T;
    const texts = [
      "GET",
      "",
      "\x1b]0;x\x07\r\n\x9b2J\u202e",
      "日本語",
      "\u2028\ud800",
      "e\u0301\ttab",
      "aGk=",
      "x".repeat(300),
    ];
    const numbers = [0, 200, -3, 1.5, 1e30, 5_000_000];
    const keys: Key[] = ["layout", "filter", "up", "down", "enter", "escape"];
    for (let run = 0; run < 50; run += 1) {
      const model = viewed("horizontal");
      Object.assign(model, { columns: below(200), rows: below(60) });
      for (let step = 0; step < 30; step += 1) {
        if (below(2) === 0) {
          model.key(oneOf(keys));
        } else {
          model.frame({
            type: oneOf(["http_req", "http_res"]),
            id: oneOf(["a", "b"]),
            method: oneOf(texts),
            url: oneOf(texts),
            status: oneOf(numbers),
            status_text: oneOf(texts),
            duration_ms: oneOf(numbers),
            body_size: oneOf(numbers),
            body_b64: Buffer.from(oneOf(texts)).toString(oneOf(["base64", "utf8"])),
            headers: { [oneOf(texts)]: oneOf(texts) },
          });
        }
        const lines = render(model);
        expect(lines.length).toBeLessThanOrEqual(model.rows);
        for (const line of lines) {
          expect(line).not.toMatch(/[\p{C}\u2028\u2029]/u);
          expect([...line].reduce((sum, character) => sum + charWidth(character), 0)).toBeLessThanOrEqual(
            model.columns,
          );
        }
      }
    }
  });
});

describe("a body", () => {
  it.each([
    [{ body: "aGk=" }, "hi"],
    [{ body: "/w==" }, "\ufffd"],
    [{ body: "!!!notb64" }, "(decode error)"],
    [{ body: "aGk" }, "(decode error)"],
    [{ truncated: true, binary: true, size: 2048 }, "(truncated, 2.0KB)"],
    [{ binary: true, size: 3 * 1024 * 1024 }, "(binary, 3.0MB)"],
  ])("of %j is %s", (content, shown) => {
    const request = { headers: [], body: "", size: 0, truncated: false, binary: false, ...content };
    const lines = detailLines({ id: "1", method: "GET", url: "/", request, answer: undefined });
    expect(lines.slice(-2)).toEqual(["Request Body", shown]);
  });
});

describe("text that is too long", () => {
  it.each([
    ["short", 40, "short"],
    ["abcdef", 4, "abc…"],
    ["abcd", 4, "abcd"],
    ["ab", 1, "…"],
    ["ab", 0, ""],
    ["", 0, ""],
    ["éééé", 3, "éé…"],
    ["日本語", 6, "日本語"],
    ["日本語", 5, "日本…"],
    ["日本語", 4, "日…"],
    ["e\u0301e\u0301", 2, "e\u0301e\u0301"],
  ])("%j in %i cells is %j", (text, width, shown) => {
    expect(cut(text, width)).toBe(shown);
  });
});
