//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the hub makes of a program that shares its session by a tunnel, and what that program is told. */

import { describe, expect, it, vi } from "vitest";
import { workerArrival } from "../../hub/index.ts";
import { loadGolden } from "../../testing/golden.ts";
import { recording } from "../../testing/recording-logger.ts";
import { FakeSocket, joinBrowser, settled } from "../../testing/socket-harness.ts";
import {
  CHANNEL_CONTROL,
  CHANNEL_DATA,
  CHANNEL_HTTP,
  CHANNEL_TCP,
  encodeControl,
  encodeFrame,
  FLAG_EOF,
} from "../../tunnel/index.ts";
import { SessionHub, type SessionHubOptions } from "../session-hub.ts";
import { serveTunnel } from "./tunnel-socket.ts";

interface Row {
  name: string;
  payload: string;
  viewer: Record<string, unknown>[];
}

const {
  tunnel_http: HTTP,
  tunnel_control: CONTROL,
  still_here: STILL_HERE,
  now: NOW,
} = loadGolden<{ tunnel_http: Row[]; tunnel_control: Row[]; still_here: string; now: number }>(
  "workerframes_golden.json",
);

const bytes = (text: string) => new TextEncoder().encode(text);
const output = (text: string) => encodeFrame(CHANNEL_DATA, bytes(text));
const http = (text: string) => encodeFrame(CHANNEL_HTTP, bytes(text));

/** A program that connects, and what the server is told of it. */
async function share(hub: SessionHub, arrival = workerArrival()) {
  const told: boolean[] = [];
  const agent = new FakeSocket().serve((connection) =>
    serveTunnel(hub, connection, {
      workerId: "w1",
      admitted: true,
      arrival,
      onConnected: (now) => void told.push(now),
    }),
  );
  await settled();
  return { agent, told };
}

/** A hub with a program in it, and a browser that has seen it come. */
async function build(options: SessionHubOptions = {}) {
  const { logger, lines } = recording();
  const hub = new SessionHub({ wallNow: () => NOW, logger, ...options });
  const browser = await joinBrowser(hub);
  const { agent, told } = await share(hub);
  browser.news();
  return { hub, browser, agent, told, lines };
}

describe("a program that shares a session", () => {
  it("is refused without the right token", async () => {
    const hub = new SessionHub();
    const told = vi.fn();
    const agent = new FakeSocket().serve((connection) =>
      serveTunnel(hub, connection, { workerId: "w1", admitted: false, arrival: 1, onConnected: told }),
    );
    await agent.leave();
    expect(agent.closed).toEqual({ code: 1008, reason: "authentication required" });
    expect(hub.registry.get("w1")).toBeUndefined();
    expect(told).not.toHaveBeenCalled();
  });

  it("comes and goes as any worker does", async () => {
    const { hub, browser, agent, told } = await build();
    expect(told).toEqual([true]);
    // It has no way to be asked for its screen.
    expect(agent.bytes).toEqual([]);
    await agent.leave();
    expect(browser.news()).toMatchObject([{ type: "worker_disconnected", worker_id: "w1" }]);
    expect(told).toEqual([true, false]);
    await browser.leave();
    expect(hub.registry.get("w1")).toBeUndefined();
  });

  it("is not gone when it has only given way to a later one", async () => {
    const { hub, browser, agent, told } = await build();
    const later = await share(hub);
    expect(agent.closed?.code).toBe(4409);
    await agent.leave();
    expect([told, later.told]).toEqual([[true], [true]]);
    await later.agent.type(output("later"));
    expect(browser.news()).toContainEqual({ type: "data", data: "later" });
    await later.agent.leave();
    expect(later.told).toEqual([true, false]);
  });

  it("is never there when a later one was faster, or the hub is full", async () => {
    const early = workerArrival();
    const { hub, browser, agent } = await build({ maxWorkers: 1 });
    const late = await share(hub, early);
    expect(late.agent.closed?.code).toBe(4409);
    expect(late.told).toEqual([]);
    await agent.leave();
    await browser.leave();
  });

  it("is heard no more once another has its place", async () => {
    const { hub, browser, agent } = await build();
    vi.spyOn(agent, "close").mockImplementation(() => undefined);
    const later = await share(hub);
    browser.news();
    await agent.type(output("stale"));
    expect(browser.news()).toEqual([]);
    await later.agent.leave();
  });
});

describe("what the program sends", () => {
  const replay = (channel: number) => async (row: Row) => {
    const { browser, agent } = await build();
    await agent.type(encodeFrame(channel, bytes(row.payload)));
    const seen = browser.news();
    expect(seen).toEqual(row.viewer);
    await agent.type(output(STILL_HERE));
    expect(browser.news()).toEqual([{ type: "data", data: STILL_HERE }]);
    await agent.leave();
  };

  it.each(HTTP)("of an exchange: $name", replay(CHANNEL_HTTP));
  it.each(CONTROL)("of itself: $name", replay(CHANNEL_CONTROL));

  it("is output of the terminal on whatever other channel, also when a character is split", async () => {
    const { hub, browser, agent } = await build();
    for (const byte of bytes("\ufeffhé😀!")) {
      await agent.type(encodeFrame(CHANNEL_DATA, Uint8Array.of(byte)));
    }
    await agent.type(encodeFrame(CHANNEL_TCP, Uint8Array.of(0xff)));
    const seen = browser.news();
    expect(seen.map(({ data }) => data).join("")).toBe("\ufeffhé😀!\ufffd");
    expect(seen.every(({ data }) => data !== "")).toBe(true);
    expect(await hub.recentEvents("w1", 100, { principal: undefined } as never)).not.toContainEqual(
      expect.objectContaining({ type: "term" }),
    );
    await agent.leave();
  });

  it("is of its own channel, though a character of another is not whole yet", async () => {
    const { browser, agent } = await build();
    await agent.type(encodeFrame(CHANNEL_DATA, Uint8Array.of(0xc3)));
    await agent.type(encodeFrame(CHANNEL_TCP, bytes("tcp")));
    await agent.type(encodeFrame(CHANNEL_DATA, Uint8Array.of(0xa9)));
    expect(browser.news().map(({ data }) => data)).toEqual(["tcp", "é"]);
    await agent.leave();
  });

  it("is said to be cut off when a character is never whole", async () => {
    const { browser, agent } = await build();
    const begun = bytes("😀").slice(0, 2);
    await agent.type(encodeFrame(CHANNEL_DATA, begun));
    await agent.type(encodeFrame(CHANNEL_TCP, begun));
    expect(browser.news()).toEqual([]);
    await agent.type(encodeFrame(CHANNEL_TCP, new Uint8Array(), FLAG_EOF));
    expect(browser.news()).toEqual([{ type: "data", data: "\ufffd" }]);
    // The channel begins anew.
    await agent.type(encodeFrame(CHANNEL_TCP, bytes("é")));
    expect(browser.news()).toEqual([{ type: "data", data: "é" }]);
    await agent.leave();
    expect(browser.news()).toMatchObject([{ type: "data", data: "\ufffd" }, { type: "worker_disconnected" }]);
  });

  it("is let go when it says nothing, and the program stays", async () => {
    const { browser, agent, lines } = await build();
    lines.length = 0;
    for (const message of ["text", new Uint8Array(), Uint8Array.of(1), encodeFrame(CHANNEL_DATA, new Uint8Array())]) {
      await agent.type(message);
    }
    await agent.type(encodeFrame(CHANNEL_HTTP, bytes("{}"), FLAG_EOF));
    await agent.type(encodeControl({ type: "resize", cols: 1, rows: 1 }));
    await agent.type(encodeControl({ type: "close", channel: 1 }));
    await agent.type(encodeControl({ type: "mystery" }));
    await agent.type(encodeFrame(CHANNEL_CONTROL, bytes("{")));
    await agent.type(encodeControl({ type: "snapshot", raw_tail: 7 }));
    await agent.type(http("{"));
    expect(browser.news()).toEqual([]);
    expect(lines.map(({ event }) => event)).toEqual([
      "tunnel_text_message",
      "tunnel_eof",
      "tunnel_resize",
      "tunnel_close",
      "tunnel_unknown_control",
      "tunnel_bad_control",
      "tunnel_bad_snapshot",
      "tunnel_bad_http_frame",
    ]);
    expect(agent.closed).toBeUndefined();
    await agent.leave();
  });

  it("cannot be what only the server says", async () => {
    const { hub, browser, agent } = await build();
    for (const type of ["hijack_state", "term", "", " http_req", "HTTP_REQ"]) {
      await agent.type(http(JSON.stringify({ type, hijacked: true, owner: "me" })));
    }
    expect(browser.news()).toEqual([]);
    await agent.type(http(JSON.stringify({ type: "http_res", _channel: "x" })));
    expect(browser.news()).toEqual([{ type: "http_res", _channel: "http" }]);
    const events = await hub.recentEvents("w1", 100, { principal: undefined } as never);
    expect(events.map(({ type }) => type)).toEqual(["http_res"]);
    await agent.leave();
  });

  it("is on record as `http` when it has no type", async () => {
    const { hub, agent } = await build();
    await agent.type(http(JSON.stringify({ url: "/x" })));
    expect(await hub.recentEvents("w1", 1, { principal: undefined } as never)).toMatchObject([
      { type: "http", data: { url: "/x", _channel: "http" } },
    ]);
    await agent.leave();
  });

  it("says who may type, `open` unless it says otherwise", async () => {
    const { hub, agent } = await build();
    const mode = async (message: Record<string, unknown>) => {
      await agent.type(encodeControl({ type: "open", ...message }));
      return hub.registry.get("w1")?.inputMode;
    };
    expect(await mode({ input_mode: "hijack" })).toBe("hijack");
    expect(await mode({ input_mode: "root" })).toBe("hijack");
    expect(await mode({})).toBe("open");
    await agent.leave();
  });

  it("does not hide a fault of the hub's", async () => {
    const { hub, agent } = await build();
    vi.spyOn(hub, "showSnapshot").mockRejectedValue(new Error("fault"));
    await agent.type(encodeControl({ type: "snapshot" }));
    await expect(agent.leave()).rejects.toThrow("fault");
  });
});

describe("what the program is told", () => {
  it("is what is typed, as it is, and what is to be done to an exchange", async () => {
    const { hub, agent } = await build();
    const sent = async (message: Record<string, unknown>) => {
      expect(await hub.sendWorker("w1", message)).toBe(true);
      return agent.bytes.splice(0);
    };
    expect(await sent({ type: "input", data: "lé\x10\r" })).toEqual([...output("lé\x10\r")]);
    for (const type of ["http_action", "http_intercept_toggle", "http_inspect_toggle"]) {
      expect(await sent({ type, id: "é" })).toEqual([...http(`{"type":"${type}","id":"\\u00e9"}`)]);
    }
    for (const type of ["snapshot_req", "analyze_req", "control"]) {
      expect(await sent({ type, action: "pause" })).toEqual([]);
    }
    agent.broken = true;
    expect(await hub.sendWorker("w1", { type: "input", data: "x" })).toBe(false);
    await agent.leave();
  });
});
