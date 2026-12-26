//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Frames that nest too deep are what frames that cannot be read are, whoever sends them. */

import { describe, expect, it } from "vitest";
import { workerArrival } from "../../hub/index.ts";
import { FakeSocket, joinBrowser, joinWorker, settled, WORKER_TOKEN } from "../../testing/socket-harness.ts";
import { CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, encodeFrame } from "../../tunnel/index.ts";
import { SessionHub } from "../session-hub.ts";
import { serveTunnel } from "./tunnel-socket.ts";

/** An object of `type` that nests `levels` deep. */
const nested = (type: string, levels: number) =>
  `{"type":"${type}","deep":${"[".repeat(levels - 1)}${"]".repeat(levels - 1)}}`;

const framed = (json: string) => `\x10\x02${json.length.toString(16).padStart(8, "0")}:${json}`;

/** What becomes of a browser or a worker that sends `text`, and then `next`. */
async function conversation(peer: "browser" | "worker", text: string, next: string) {
  const hub = new SessionHub({ workerToken: WORKER_TOKEN, wallNow: () => 1000 });
  const worker = await joinWorker(hub);
  const browser = await joinBrowser(hub);
  browser.news();
  worker.news();
  const [from, to] = peer === "browser" ? [browser, worker] : [worker, browser];
  await from.type(framed(text));
  await from.type(next);
  const seen = { closed: from.closed, told: from.news().map(({ type }) => type), passedOn: to.news() };
  await browser.leave();
  await worker.leave();
  return seen;
}

/** What a tunnel's `payload` on `channel` becomes, and what is said behind it. */
async function tunnelled(channel: number, payload: string) {
  const hub = new SessionHub({ wallNow: () => 1000 });
  const agent = new FakeSocket().serve((connection) =>
    serveTunnel(hub, connection, { workerId: "w1", admitted: true, arrival: workerArrival(), onConnected: () => {} }),
  );
  await settled();
  const browser = await joinBrowser(hub);
  browser.news();
  await agent.type(encodeFrame(channel, new TextEncoder().encode(payload)));
  await agent.type(encodeFrame(CHANNEL_DATA, new TextEncoder().encode("on")));
  const seen = { closed: agent.closed, news: browser.news() };
  await browser.leave();
  await agent.leave();
  return seen;
}

describe.each(["browser", "worker"] as const)("a control frame of a %s", (peer) => {
  const type = peer === "browser" ? "ping" : "analysis";

  it("may nest 32 levels deep", async () => {
    const seen = await conversation(peer, nested(type, 32), "on");
    expect(seen.closed).toBeUndefined();
    expect(seen).toEqual(await conversation(peer, nested(type, 2), "on"));
  });

  it.each([33, 5000, 200_000])("cannot be read at %i levels", async (levels) => {
    const seen = await conversation(peer, nested(type, levels), "on");
    const closed = { code: 1003, reason: "control payload nests deeper than 32" };
    expect(seen).toEqual({ ...(await conversation(peer, nested(type, 2).slice(0, -1), "on")), closed });
  });
});

describe.each([
  ["the control channel", CHANNEL_CONTROL, "snapshot"],
  ["the channel for requests", CHANNEL_HTTP, "http_req"],
])("a frame of a tunnel on %s", (_name, channel, type) => {
  it("may nest 64 levels deep", async () => {
    expect((await tunnelled(channel, nested(type, 64))).closed).toEqual(
      (await tunnelled(channel, nested(type, 2))).closed,
    );
  });

  it.each([65, 5000, 200_000])("cannot be read at %i levels", async (levels) => {
    const seen = await tunnelled(channel, nested(type, levels));
    expect(seen).toEqual(await tunnelled(channel, nested(type, 2).slice(0, -1)));
    expect(seen.news).toContainEqual({ type: "data", data: "on" });
  });
});
