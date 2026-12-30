//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the hub makes of a program that shares its session by a tunnel, and what that program is told. */

import { describe, expect, it, vi } from "vitest";
import { workerArrival } from "../../hub/index.ts";
import { loadGolden, must } from "../../testing/golden.ts";
import { recording } from "../../testing/recording-logger.ts";
import { FakeSocket, joinBrowser, joinWorker, settled, WORKER_TOKEN } from "../../testing/socket-harness.ts";
import {
  CHANNEL_CONTROL,
  CHANNEL_DATA,
  CHANNEL_HTTP,
  CHANNEL_TCP,
  encodeControl,
  encodeFrame,
  FLAG_EOF,
} from "../../tunnel/index.ts";
import type { StoredEvent } from "../event-log.ts";
import { SessionHub, type SessionHubOptions } from "../session-hub.ts";
import { httpMessage, SHARE_SCREEN_CHARS, serveTunnel } from "./tunnel-socket.ts";

interface Row {
  name: string;
  payload: string;
  viewer: Record<string, unknown>[];
}

const {
  tunnel_http: HTTP,
  tunnel_control: CONTROL,
  tunnel_data: DATA,
  still_here: STILL_HERE,
  event_chars: EVENT_CHARS,
  activity: ACTIVITY,
  now: NOW,
} = loadGolden<{
  tunnel_http: Row[];
  tunnel_control: Row[];
  tunnel_data: {
    name: string;
    ends: boolean;
    frames: { channel: number; flags: number; hex: string }[];
    shown: string;
    /** What its events hold of it. */
    kept: string;
  }[];
  still_here: string;
  event_chars: number;
  activity: { door: string; name: string; sent: string | null; counts: boolean }[];
  now: number;
}>("workerframes_golden.json");

const bytes = (text: string) => new TextEncoder().encode(text);
const output = (text: string) => encodeFrame(CHANNEL_DATA, bytes(text));
const http = (text: string) => encodeFrame(CHANNEL_HTTP, bytes(text));

/** A program that connects, and what the server is told of it. */
async function share(hub: SessionHub, arrival = workerArrival()) {
  const told: boolean[] = [];
  const agent = new FakeSocket().serve((connection) =>
    serveTunnel(hub, connection, {
      workerId: "w1",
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

  it("is never there when the hub has no place for it", async () => {
    const hub = new SessionHub({ maxWorkers: 1, workerToken: WORKER_TOKEN });
    const other = await joinWorker(hub, "w2");
    const { agent, told } = await share(hub);
    await agent.leave();
    expect(agent.closed?.code).toBe(1008);
    expect(told).toEqual([]);
    await other.leave();
  });

  it("is heard no more once its session is taken away", async () => {
    const { hub, browser, agent } = await build();
    vi.spyOn(hub.registry, "get").mockReturnValue(undefined);
    await agent.type(output("stale"));
    expect(browser.news()).toEqual([]);
    vi.restoreAllMocks();
    await agent.leave();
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

  it.each(DATA)("as output, in pieces of UTF-8: $name", async ({ ends, frames, shown, kept }) => {
    const { hub, browser, agent } = await build({ maxEventDataChars: EVENT_CHARS });
    const appended = vi.spyOn(hub.events, "append");
    for (const { channel, flags, hex } of frames) {
      await agent.type(encodeFrame(channel, Buffer.from(hex, "hex"), flags));
    }
    if (ends) {
      await agent.leave();
    }
    const seen = browser.news();
    expect(seen.map(({ type }) => type)).toEqual([
      ...seen.slice(ends ? 1 : 0).map(() => "data"),
      ...(ends ? ["worker_disconnected"] : []),
    ]);
    expect(seen.map(({ data }) => data ?? "").join("")).toBe(shown);
    const events = appended.mock.results.map(({ value }) => value as StoredEvent);
    expect(events.flatMap(({ type, data }) => (type === "term" ? [data.data] : [])).join("")).toBe(kept);
    await agent.leave();
  });

  it.each(ACTIVITY.filter(({ door }) => door === "tunnel"))("keeps its session, or does not: $name", async (row) => {
    let clock = 0;
    const hub = new SessionHub({ now: () => clock });
    const browser = await joinBrowser(hub);
    const last = () => hub.registry.get("w1")?.lastActivityAt;
    clock = 1;
    const { agent } = await share(hub);
    expect(last()).toBe(1);
    clock = 2;
    if (row.sent !== null) {
      await agent.type(Buffer.from(row.sent, "hex"));
    }
    expect(last() === clock || row.sent === null).toBe(row.counts);
    await agent.leave();
    await browser.leave();
  });

  it("is output of the terminal on whatever other channel, also when a character is split", async () => {
    const { hub, browser, agent } = await build();
    const tell = vi.spyOn(hub.router, "broadcast");
    const active = vi.spyOn(hub.store, "touchActivity");
    const texts = ["\ufeff", "h", "é", "😀", "!", "\ufffd"];
    for (const byte of bytes("\ufeffhé😀!")) {
      await agent.type(encodeFrame(CHANNEL_DATA, Uint8Array.of(byte)));
    }
    await agent.type(encodeFrame(CHANNEL_TCP, Uint8Array.of(0xff)));
    const seen = browser.news();
    expect(seen.map(({ data }) => data).join("")).toBe("\ufeffhé😀!\ufffd");
    // Nothing is told of a byte that is no character yet.
    expect(tell.mock.calls).toEqual(texts.map((data) => ["w1", { type: "term", data, ts: NOW }]));
    expect(active).toHaveBeenCalledTimes(texts.length);
    const events = await hub.recentEvents("w1", 100, { principal: undefined } as never);
    expect(events.filter(({ type }) => type === "term").map(({ data }) => data)).toEqual(
      texts.map((data) => ({ data })),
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
    const about = { worker_id: "w1" };
    const error = expect.any(String);
    expect(lines.map(({ event, fields }) => [event, fields])).toEqual([
      ["tunnel_text_message", about],
      ["tunnel_eof", { ...about, channel: CHANNEL_HTTP }],
      ["tunnel_resize", about],
      ["tunnel_close", about],
      ["tunnel_unknown_control", about],
      ["tunnel_bad_control", about],
      ["tunnel_bad_snapshot", { ...about, error: "InvalidWorkerFrameError" }],
      ["tunnel_bad_http_frame", { ...about, error }],
    ]);
    expect(agent.closed).toBeUndefined();
    await agent.leave();
  });

  it("keeps malformed HTTP payloads out of warnings", async () => {
    const { agent, lines } = await build();
    await agent.type(http("private-payload"));
    expect(lines.at(-1)).toMatchObject({ event: "tunnel_bad_http_frame", fields: { error: "Error" } });
    expect(JSON.stringify(lines)).not.toContain("private");
    await agent.leave();
  });

  it("cannot be what only the server says", async () => {
    const { hub, browser, agent, lines } = await build();
    const types = ["hijack_state", "term", "", " http_req", "HTTP_REQ", 7];
    for (const type of types) {
      await agent.type(http(JSON.stringify({ type, hijacked: true, owner: "me" })));
    }
    expect(browser.news()).toEqual([]);
    const refused = { worker_id: "w1", error: "InvalidWorkerFrameError" };
    expect(lines.filter(({ event }) => event === "tunnel_bad_http_frame").map(({ fields }) => fields)).toEqual(
      types.map(() => refused),
    );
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
    const { hub, agent, lines } = await build();
    const mode = async (message: Record<string, unknown>) => {
      await agent.type(encodeControl({ type: "open", ...message }));
      return hub.registry.get("w1")?.inputMode;
    };
    expect(await mode({ input_mode: "hijack" })).toBe("hijack");
    expect(await mode({ input_mode: "root" })).toBe("hijack");
    expect(await mode({})).toBe("open");
    expect(lines.filter(({ event }) => event === "tunnel_open")).toHaveLength(3);
    await agent.leave();
  });

  it("keeps the session from being idle, output and exchanges alike", async () => {
    const { hub, agent } = await build();
    const state = must(hub.registry.get("w1"), "the worker");
    for (const message of [output("x"), http('{"type":"http_req"}')]) {
      state.lastActivityAt = -1;
      await agent.type(message);
      expect(state.lastActivityAt).toBeGreaterThan(-1);
    }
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

interface ShareStep {
  output?: string;
  repeat?: number;
  snapshot?: string;
  replace?: true;
  close?: true;
  screen: string | null;
}
const shares = loadGolden<{ limit: number; cases: { name: string; steps: ShareStep[] }[] }>("sharescreen_golden.json");

describe("a late browser on a terminal share", () => {
  it.each(shares.cases)("$name", async ({ steps }) => {
    const { hub, browser, agent } = await build();
    let active = agent;
    for (const step of steps) {
      if (step.output !== undefined) await active.type(output(step.output.repeat(step.repeat ?? 1)));
      else if (step.snapshot !== undefined)
        await active.type(encodeControl({ type: "snapshot", screen: step.snapshot }));
      else if (step.replace) {
        const old = active;
        active = (await share(hub)).agent;
        await old.leave();
      } else await active.leave();
      const late = await joinBrowser(hub);
      const screens = late.of("snapshot").map((frame) => frame.screen);
      expect(screens).toEqual(step.screen === null ? [] : [step.screen]);
      await late.leave();
    }
    await browser.leave();
  });

  it("shows split UTF-8 with each viewer's own redaction and no extra events", async () => {
    const { hub, agent } = await build({
      outputPolicy: async ({ role }) => (role === "viewer" ? [{ pattern: "hidden", replacement: "***" }] : []),
    });
    const data = bytes("hidden é界🙂");
    for (const part of [data.slice(0, -2), data.slice(-2)]) await agent.type(encodeFrame(CHANNEL_DATA, part));
    expect((await joinBrowser(hub, { role: "viewer" })).of("snapshot")).toMatchObject([{ screen: "*** é界🙂" }]);
    expect((await joinBrowser(hub)).of("snapshot")).toMatchObject([{ screen: "hidden é界🙂" }]);
    expect([...must(hub.registry.get("w1"), "session").events].map((e) => e.type)).not.toContain("snapshot");
    await agent.leave();
  });
});

it("keeps the last bytes of a departing channel out of the replacement's screen", async () => {
  const { hub, agent } = await build();
  for (const channel of [CHANNEL_TCP, CHANNEL_DATA]) {
    await agent.type(encodeFrame(channel, Uint8Array.of(0xc3)));
  }
  const later = new FakeSocket();
  vi.spyOn(hub.router, "broadcast").mockImplementationOnce(async () => {
    later.serve((connection) =>
      serveTunnel(hub, connection, { workerId: "w1", arrival: workerArrival(), onConnected: () => undefined }),
    );
    await settled();
    await later.type(output("next"));
  });
  await agent.leave();
  expect(hub.registry.get("w1")?.lastSnapshot?.screen).toBe("next");
  await later.leave();
});

it("explains why a non-HTTP message is not accepted as an exchange", () => {
  expect(() => httpMessage(bytes('{"type":"resize"}'))).toThrow("not a message about HTTP");
});

it("keeps other channels out of the stored terminal screen", async () => {
  const { hub, agent } = await build();
  await agent.type(output("terminal"));
  await agent.type(encodeFrame(CHANNEL_TCP, bytes("other")));
  expect(hub.registry.get("w1")?.lastSnapshot?.screen).toBe("terminal");
  await agent.leave();
});

it("drops a received frame before decoding it if the worker has left", async () => {
  const { hub, agent, lines } = await build();
  const get = vi.spyOn(hub.registry, "get").mockReturnValueOnce(undefined);
  await agent.type("ignored");
  get.mockRestore();
  await agent.leave();
  expect(lines.map((line) => line.event)).not.toContain("tunnel_text_message");
});

it("can lose the session between receiving and storing output", async () => {
  const { hub, agent } = await build();
  const state = must(hub.registry.get("w1"), "session");
  const get = vi.spyOn(hub.registry, "get").mockReturnValueOnce(state).mockReturnValueOnce(undefined);
  await agent.type(output("removed"));
  get.mockRestore();
  await agent.leave();
  expect(state.lastSnapshot).toBeUndefined();
});

it("only slices beyond the screen limit and bounds the text expanded into code points", async () => {
  const { hub, agent } = await build();
  const slice = vi.spyOn(String.prototype, "slice");
  try {
    await agent.type(output("a".repeat(SHARE_SCREEN_CHARS)));
    expect(slice).not.toHaveBeenCalledWith(-2 * SHARE_SCREEN_CHARS);
    await agent.type(output("🙂".repeat(SHARE_SCREEN_CHARS + 1)));
    expect(slice).toHaveBeenCalledWith(-2 * SHARE_SCREEN_CHARS);
    expect(hub.registry.get("w1")?.lastSnapshot?.screen).toBe("🙂".repeat(SHARE_SCREEN_CHARS));
  } finally {
    slice.mockRestore();
    await agent.leave();
  }
});
