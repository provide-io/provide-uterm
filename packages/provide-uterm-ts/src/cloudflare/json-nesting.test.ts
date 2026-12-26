//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Whoever sends the Worker JSON has its nesting checked before it is parsed. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MAX_JSON_DEPTH } from "../control-channel/index.ts";
import { as, Edge } from "../testing/cf-edge.ts";
import { type Asked, Deployment, hosted, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { CHANNEL_CONTROL, CHANNEL_HTTP, encodeFrame } from "../tunnel/protocol.ts";
import { MAX_BODY_BYTES } from "./index.ts";

/** An object that nests this deep, with fields of its own. */
const nested = (depth: number, fields = ""): string =>
  `{${fields}"n":${"[".repeat(depth - 1)}${"]".repeat(depth - 1)}}`;
/** The first level that is refused, one that a parser may have trouble with, and one that is sure to be. */
const TOO_DEEP = [MAX_JSON_DEPTH + 1, 5000, 200_000];
const TOO_DEEP_FOR_A_BODY = TOO_DEEP.filter((depth) => 2 * depth < MAX_BODY_BYTES);
const MALFORMED = "{";

beforeEach(stubWorkerd);
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("a token", () => {
  /** A token with one part put in the place of its own. */
  async function made(part: 0 | 1, json: string): Promise<Asked> {
    const parts = (await tokenFor("ann", ["admin"])).split(".");
    parts[part] = Buffer.from(json).toString("base64url");
    return { token: parts.join(".") };
  }

  it.each([0, 1] as const)("is refused like a malformed one, part %i", async (part) => {
    const edge = new Edge();
    const [malformed, ...deep] = await Promise.all(
      [MALFORMED, ...TOO_DEEP.map((depth) => nested(depth))].map(async (json) => {
        const [status, said] = (await edge.told("/api/sessions", await made(part, json))) as [
          number,
          { detail: string },
        ];
        // Then the parser's own words.
        return [status, { ...said, detail: said.detail.split(": ")[0] }];
      }),
    );
    expect(malformed).toMatchObject([401, { detail: "failed to verify token" }]);
    expect(deep).toEqual(TOO_DEEP.map(() => malformed));
    expect(await edge.told("/api/sessions", await as("admin"))).toEqual([200, []]);
  });

  it("may have claims up to the limit", async () => {
    const claims = (depth: number) => tokenFor("ann", ["admin"], JSON.parse(nested(depth)));
    const edge = new Edge();
    expect((await edge.ask("/api/sessions", { token: await claims(MAX_JSON_DEPTH) })).status).toBe(200);
    expect((await edge.ask("/api/sessions", { token: await claims(MAX_JSON_DEPTH + 1) })).status).toBe(401);
  });
});

describe("a request's body", () => {
  const LOGIN = '"event":"open","username":"ann","tty":"/dev/pts/3",';
  it.each([
    ["POST", "/api/pam-events", LOGIN],
    ["DELETE", "/api/sessions", ""],
  ])("is refused like a malformed one: %s %s", async (method, path, fields) => {
    const edge = new Edge();
    const send = async (body: string) => await edge.ask(path, { ...(await as("admin")), method, body });
    const malformed = await send(MALFORMED);
    expect(malformed.status).toBeGreaterThanOrEqual(400);
    expect(malformed.status).toBeLessThan(500);
    const text = await malformed.text();
    for (const depth of TOO_DEEP_FOR_A_BODY) {
      const response = await send(nested(depth, fields));
      expect([response.status, await response.text()]).toEqual([malformed.status, text]);
    }
    expect((await send(nested(200_000, fields))).status).toBe(413);
    // One that can be read is judged by what it says.
    expect(await (await send(nested(MAX_JSON_DEPTH, fields))).text()).not.toBe(text);
  });

  it("says as little as a malformed one where it may be missing", async () => {
    const edge = new Edge();
    const make = async (body: string) =>
      (await edge.told("/api/profiles", { ...(await as("admin")), method: "POST", body })) as [number, unknown];
    const NAMED = '"name":"box",';
    for (const depth of TOO_DEEP_FOR_A_BODY) {
      expect(await make(nested(depth, NAMED))).not.toMatchObject([200, { name: "box" }]);
    }
    expect(await make(nested(MAX_JSON_DEPTH, NAMED))).toMatchObject([200, { name: "box" }]);
  });

  it("is refused by a session's object too", async () => {
    const { app } = await hosted();
    const send = async (body: string) =>
      await app.ask("/worker/s1/input_mode", { ...(await as("admin")), method: "POST", body });
    const malformed = await send(MALFORMED);
    for (const depth of TOO_DEEP_FOR_A_BODY) {
      expect((await send(nested(depth, '"input_mode":"open",'))).status).toBe(malformed.status);
    }
    expect(malformed.status).toBe(400);
    expect((await send(nested(MAX_JSON_DEPTH, '"input_mode":"open",'))).status).toBe(200);
  });
});

describe("a frame", () => {
  const FRAME_LEVELS = 32;
  const TOO_DEEP_FOR_A_FRAME = [FRAME_LEVELS + 1, 5000, 200_000];
  const control = (json: string): string => `\x10\x02${json.length.toString(16).padStart(8, "0")}:${json}`;

  it.each(["worker", "browser"] as const)("of a %s is refused, and the next one is not", async (who) => {
    const { app, worker } = await hosted();
    const browser = await app.browser();
    browser.take();
    const sender = who === "worker" ? worker : browser;
    const [type, answer] = who === "worker" ? ["snapshot", "snapshot"] : ["ping", "heartbeat"];
    for (const depth of TOO_DEEP_FOR_A_FRAME) {
      await app.say(sender, control(nested(depth, `"type":"${type}","screen":"$ ",`)));
      expect(sender.take()).toEqual([
        expect.objectContaining({ type: "error", message: "control payload nests deeper than 32" }),
      ]);
    }
    expect([worker.closed, browser.closed, browser.take()]).toEqual([[], [], []]);
    await app.say(sender, control(nested(FRAME_LEVELS, `"type":"${type}","screen":"$ ",`)));
    expect(browser.take()).toEqual([expect.objectContaining({ type: answer })]);
  });

  it.each([
    ["the tunnel itself", CHANNEL_CONTROL],
    ["a request", CHANNEL_HTTP],
  ])("of a tunnel about %s is refused, and the next one is not", async (_what, channel) => {
    vi.spyOn(console, "warn").mockReturnValue();
    const app = new Deployment();
    const agent = await app.connect("/tunnel/s1", { token: WORKER_TOKEN });
    const browser = await app.browser();
    browser.take();
    const say = async (json: string) =>
      await app.say(agent, Uint8Array.from(encodeFrame(channel, Buffer.from(json))).buffer);
    const fields = channel === CHANNEL_HTTP ? '"type":"http_req",' : '"type":"open","input_mode":"open",';
    for (const depth of TOO_DEEP) {
      await say(nested(depth, fields));
      expect(console.warn).toHaveBeenLastCalledWith(
        "tunnel frame that cannot be read worker_id=s1: invalid control payload",
      );
    }
    expect([agent.closed, browser.take()]).toEqual([[], []]);
    await say(nested(FRAME_LEVELS, fields));
    expect(browser.take()).toHaveLength(1);
    expect(console.warn).toHaveBeenCalledTimes(TOO_DEEP.length);
  });
});
