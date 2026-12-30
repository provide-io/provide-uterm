//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hashToken } from "../serverauth/token-hash.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import {
  CHANNEL_CONTROL,
  CHANNEL_DATA,
  CHANNEL_HTTP,
  CHANNEL_TCP,
  decodeFrame,
  encodeControl,
  encodeFrame,
  FLAG_EOF,
} from "../tunnel/protocol.ts";
import { frameForTunnel, isTunnel, KV_REFRESH_S, Session, TUNNEL_SCREEN_CHARS, UNFINISHED_CHANNELS } from "./index.ts";

/** What the reference passes on of what an agent says about requests, and shows of what its terminal does. */
const {
  tunnel_http: ABOUT_REQUESTS,
  tunnel_control: ABOUT_THE_TUNNEL,
  tunnel_data: OUTPUT,
} = loadGolden<{
  tunnel_data: { name: string; frames: { channel: number; flags: number; hex: string }[]; shown: string }[];
  tunnel_control: { name: string; payload: string; viewer: Record<string, unknown>[] }[];
  tunnel_http: { name: string; payload: string; viewer: Record<string, unknown>[] }[];
}>("workerframes_golden.json");
/** The same of the Python Worker, and how it tells an agent something. */
const EDGE = loadGolden<{
  tunnel_http: { name: string; payload: string; sent: Record<string, unknown>[] }[];
  to_agent: { name: string; message: Record<string, unknown>; frame: string | null }[];
}>("cfframes_golden.json");

const START = 1_800_000_000;
const PATH = "/tunnel/s1";

beforeEach(async () => {
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
  await stubWorkerd();
  warnings = sdkLogs();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

let warnings: ReturnType<typeof sdkLogs>;

/** Have the agent say something, in bytes. */
async function send(app: Deployment, agent: FakeSocket, frame: Uint8Array): Promise<void> {
  await app.say(agent, Uint8Array.from(frame).buffer);
}

const shows = (text: string, channel = CHANNEL_DATA) => encodeFrame(channel, Buffer.from(text));
const about = (message: unknown) => encodeFrame(CHANNEL_HTTP, Buffer.from(JSON.stringify(message)));

/** A session with the agent of a tunnel, and somebody who looks on. */
async function running(settings: Record<string, unknown> = {}) {
  const app = new Deployment("s1", settings);
  const agent = await app.connect(PATH, { token: WORKER_TOKEN });
  const browser = await app.browser();
  browser.take();
  return { app, agent, browser };
}

describe("the agent of a tunnel", () => {
  it("comes with the tunnel's token or the deployment's, and is the session's worker", async () => {
    const app = new Deployment();
    app.register({ visibility: "public", worker_token_hash: hashToken("agent") });
    const browser = await app.browser();
    browser.take();
    for (const token of ["made-up", await tokenFor("root", ["admin"])]) {
      expect((await app.upgrade(PATH, { token })).status).toBe(403);
    }
    expect((await app.upgrade(PATH)).status).toBe(403);
    const first = await app.connect(PATH, { token: "agent" });
    expect(isTunnel(first)).toBe(true);
    expect(browser.takeTypes()).toEqual(["worker_connected"]);
    expect(app.kv.session("s1")).toMatchObject({ connected: true });
    await app.connect(PATH, { token: WORKER_TOKEN });
    expect(first.closed).toEqual([{ code: 4409, reason: "another connection of this worker took over" }]);
    // One that is no tunnel's says nothing of it.
    expect(isTunnel(await app.worker())).toBe(false);
  });

  it("forgets the screen at close and expires the session after sleep", async () => {
    const { app, agent } = await running({ SESSION_RETENTION_S: "10" });
    await send(app, agent, shows("hello"));
    await app.hangUp(agent);
    expect((await app.browser()).takeTypes()).not.toContain("snapshot");
    app.evict();
    const updates = vi.spyOn(Session.prototype, "updateRegistry");
    vi.advanceTimersByTime(9000);
    await app.ring();
    expect(app.ctx.alarmAt).toBe((START + 10) * 1000);
    expect(updates).toHaveBeenCalledWith(false);
    expect(app.kv.entries.has("session:s1")).toBe(true);
    updates.mockClear();
    vi.advanceTimersByTime(1000);
    await app.ring();
    expect(updates).not.toHaveBeenCalled();
    expect(app.kv.entries.has("session:s1")).toBe(false);
    expect(app.ctx.rows("session_events")).toBe(0);
  });

  it("leaves a connected agent alone even with a stale deadline", async () => {
    const { app } = await running();
    app.store.saveTunnelInviteState("s1", { _tunnel_due: START });
    app.evict();
    await app.ring();
    expect(app.kv.session("s1")).toMatchObject({ connected: true });
  });

  it("rechecks a deadline replaced while the alarm waits for the session", async () => {
    const { app, agent } = await running();
    await app.hangUp(agent);
    app.store.saveTunnelInviteState("s1", { _tunnel_due: START });
    const alarm = app.ring();
    app.store.saveTunnelInviteState("s1", { _tunnel_due: START + 60 });
    await alarm;
    expect(app.kv.entries.has("session:s1")).toBe(true);
    expect(app.store.loadSession("s1")?.deleted_at).toBeNull();
  });

  it("waits for a closing agent's generation to be retired", async () => {
    const { app, agent } = await running();
    app.store.saveTunnelInviteState("s1", { _tunnel_due: START });
    agent.readyState = 2;
    app.evict();
    await app.ring();
    expect(app.kv.entries.has("session:s1")).toBe(true);
    expect(app.store.loadSession("s1")?.deleted_at).toBeNull();
  });

  it("still clears the local session when the registry is not bound", async () => {
    const { app, agent } = await running();
    await app.hangUp(agent);
    Object.assign(app.env, { SESSION_REGISTRY: undefined });
    vi.advanceTimersByTime(86400000);
    await app.ring();
    expect(app.store.loadSession("s1")?.deleted_at).toBe(START + 86400);
  });

  it("retries when the registry was unavailable at expiry", async () => {
    const { app, agent } = await running();
    await app.hangUp(agent);
    vi.advanceTimersByTime(86400000);
    app.kv.broken = true;
    await app.ring();
    expect(app.kv.entries.has("session:s1")).toBe(true);
    // A browser may need an earlier wakeup, but the retry must be in the future.
    expect(app.ctx.alarmAt).toBeGreaterThan(Date.now());
    expect(app.ctx.alarmAt).toBeLessThanOrEqual(Date.now() + KV_REFRESH_S * 1000);
    app.kv.broken = false;
    vi.advanceTimersByTime(60000);
    await app.ring();
    expect(app.kv.entries.has("session:s1")).toBe(false);
  });

  it("starts a fresh retention interval after reconnecting", async () => {
    const { app, agent } = await running({ SESSION_RETENTION_S: "10" });
    await app.hangUp(agent);
    vi.advanceTimersByTime(8000);
    const next = await app.connect(PATH, { token: WORKER_TOKEN });
    await app.hangUp(agent);
    vi.advanceTimersByTime(2000);
    await app.ring();
    expect(app.kv.entries.has("session:s1")).toBe(true);
    await app.hangUp(next, "error");
    await app.ring();
    expect(app.kv.entries.has("session:s1")).toBe(true);
    vi.advanceTimersByTime(10000);
    await app.ring();
    expect(app.kv.entries.has("session:s1")).toBe(false);
  });

  it("shows what it carries, on whatever channel", async () => {
    const { app, agent, browser } = await running();
    await send(app, agent, shows("héllo "));
    await send(app, agent, shows("GET /", CHANNEL_TCP));
    await send(app, agent, shows("more", 200));
    expect(browser.take()).toEqual(["héllo ", "GET /", "more"].map((data) => ({ type: "term", data })));
    const late = await app.browser();
    expect(late.take()).toContainEqual({ type: "snapshot", screen: "héllo GET /more", ts: START });
    expect(app.ctx.rows("session_events")).toBe(4);
  });

  it("has the last of its screen kept, and not in the store", async () => {
    const { app, agent } = await running();
    await send(app, agent, shows(`x${"a".repeat(TUNNEL_SCREEN_CHARS - 1)}`));
    await send(app, agent, shows("b"));
    const screen = (await app.browser()).take().find(({ type }) => type === "snapshot")?.screen as string;
    expect(screen).toBe(`${"a".repeat(TUNNEL_SCREEN_CHARS - 1)}b`);
    expect(app.ctx.db.prepare("SELECT last_snapshot_json FROM session_state").get()?.last_snapshot_json).toBeNull();
  });

  it.each(OUTPUT)("has shown what the reference shows: $name", async ({ frames, shown }) => {
    const { app, agent, browser } = await running();
    for (const { channel, flags, hex } of frames) {
      await send(app, agent, encodeFrame(channel, Buffer.from(hex, "hex"), flags));
    }
    // Whether the connection ends says something only of what is not complete, which no row leaves out.
    await app.hangUp(agent);
    const said = browser.take().filter(({ type }) => type === "term");
    expect(said.map(({ data }) => data).join("")).toBe(shown);
  });

  it("may send a character in two frames, wherever it is split", async () => {
    const { app, agent, browser } = await running();
    for (const character of ["\u00e9", "\u20ac", "\u{1f600}", "\ufeff"]) {
      const bytes = Buffer.from(`a${character}b`);
      for (let at = 0; at <= bytes.length; at += 1) {
        await send(app, agent, encodeFrame(CHANNEL_DATA, bytes.subarray(0, at)));
        // What another channel carries is none of its bytes.
        await send(app, agent, shows("-", CHANNEL_TCP));
        await send(app, agent, encodeFrame(CHANNEL_DATA, bytes.subarray(at)));
        const shown = browser.take().map(({ data }) => data);
        expect(shown).not.toContain("");
        expect(shown.join("").replace("-", "")).toBe(`a${character}b`);
      }
    }
  });

  it("may send one half of a character before the object sleeps, and the other after it", async () => {
    const { app } = await running();
    const bytes = Buffer.from("a\u{1f600}b");
    const other = Buffer.from("\u20ac");
    for (let at = 1; at < 5; at += 1) {
      let [agent, browser] = app.evict() as [FakeSocket, FakeSocket];
      await send(app, agent, encodeFrame(CHANNEL_DATA, bytes.subarray(0, at)));
      await send(app, agent, encodeFrame(CHANNEL_TCP, other.subarray(0, 2)));
      [agent, browser] = app.evict() as [FakeSocket, FakeSocket];
      await send(app, agent, encodeFrame(CHANNEL_DATA, bytes.subarray(at)));
      expect(browser.take()).toEqual(["a", "\u{1f600}b"].map((data) => ({ type: "term", data })));
      await send(app, agent, encodeFrame(CHANNEL_TCP, other.subarray(2)));
      expect(browser.take()).toEqual([{ type: "term", data: "\u20ac" }]);
    }
  });

  it("has nothing noted for text that is whole", async () => {
    const { app, agent } = await running();
    const noted = vi.spyOn(agent, "serializeAttachment");
    await send(app, agent, shows("a\u20ac"));
    await send(app, agent, shows("b"));
    expect(noted).not.toHaveBeenCalled();
    await send(app, agent, encodeFrame(CHANNEL_DATA, Uint8Array.of(0xe2)));
    await send(app, agent, shows(""));
    expect(noted).toHaveBeenCalledTimes(1);
  });

  it("has halves kept for so many channels, and one more shown as it is", async () => {
    const { app, agent, browser } = await running();
    const half = (channel: number) => encodeFrame(channel, Buffer.from("\u20ac").subarray(0, 2));
    for (let channel = 0; channel < UNFINISHED_CHANNELS; channel += 1) {
      await send(app, agent, half(CHANNEL_HTTP + 1 + channel));
    }
    expect(browser.take()).toEqual([]);
    await send(app, agent, half(CHANNEL_HTTP + 1 + UNFINISHED_CHANNELS));
    expect(browser.take()).toEqual([{ type: "term", data: "\ufffd" }]);
    // There is room again once one is complete.
    await send(app, agent, encodeFrame(CHANNEL_HTTP + 1, Buffer.from("\u20ac").subarray(2)));
    expect(browser.take()).toEqual([{ type: "term", data: "\u20ac" }]);
    await send(app, agent, half(CHANNEL_HTTP + 1));
    expect(browser.take()).toEqual([]);
  });

  it("may begin with a mark that says how bytes are ordered, which is a character like others", async () => {
    const { app, agent, browser } = await running();
    await send(app, agent, shows("\ufeffa"));
    expect(browser.take()).toEqual([{ type: "term", data: "\ufeffa" }]);
  });

  it("has what is no character shown as one that is not known", async () => {
    const { app, agent, browser } = await running();
    const raw = async (...bytes: number[]) => {
      await send(app, agent, encodeFrame(CHANNEL_DATA, Uint8Array.from(bytes)));
      return browser.take().map(({ data }) => data);
    };
    expect(await raw(0xff, 0x61)).toEqual(["\ufffda"]);
    expect(await raw(0xe2, 0x82)).toEqual([]);
    expect(await raw(0x61)).toEqual(["\ufffda"]);
  });

  it("has a character shown that it did not finish, once the channel or the connection ends", async () => {
    const { app, agent, browser } = await running();
    const half = encodeFrame(CHANNEL_DATA, Buffer.from("\u20ac").subarray(0, 2));
    await send(app, agent, half);
    await send(app, agent, encodeFrame(CHANNEL_TCP, new Uint8Array(), FLAG_EOF));
    expect(browser.take()).toEqual([]);
    await send(app, agent, encodeFrame(CHANNEL_DATA, new Uint8Array(), FLAG_EOF));
    expect(browser.take()).toEqual([{ type: "term", data: "\ufffd" }]);
    await send(app, agent, shows("\u20ac"));
    expect(browser.take()).toEqual([{ type: "term", data: "\u20ac" }]);
    await send(app, agent, half);
    // Another one takes its place. It does not go on with that, and nobody is told.
    const second = await app.connect(PATH, { token: WORKER_TOKEN });
    expect(browser.take()).toMatchObject([{ type: "worker_connected" }]);
    await app.hangUp(agent);
    expect(browser.take()).toEqual([]);
    await send(app, second, shows("x"));
    expect(browser.take()).toEqual([{ type: "term", data: "x" }]);
    await send(app, second, half);
    await app.hangUp(second);
    expect(browser.take()).toMatchObject([{ type: "term", data: "\ufffd" }, { type: "worker_disconnected" }]);
  });

  it("has nothing kept of a character that it did not finish when its session is deleted", async () => {
    const { app, agent } = await running();
    await send(app, agent, encodeFrame(CHANNEL_DATA, Buffer.from("\u20ac").subarray(0, 2)));
    const path = `/api/sessions/${PATH.split("/").at(-1)}`;
    const answer = await app.ask(path, { method: "DELETE", token: await tokenFor("admin-1", ["admin"]) });
    expect(answer.status).toBe(200);
    await app.hangUp(agent);
    expect(app.ctx.rows("session_events")).toBe(0);
  });

  it("has nothing missed by a browser that is just connecting", async () => {
    for (let turns = 0; turns < 40; turns += 1) {
      const { app, agent } = await running();
      await send(app, agent, shows("before "));
      const connecting = app.browser("viewer", "viewer-2");
      for (let turn = 0; turn < turns; turn += 1) {
        await (turn % 4 === 0 ? new Promise((resolve) => setImmediate(resolve)) : undefined);
      }
      await send(app, agent, shows("meanwhile "));
      const browser = await connecting;
      await send(app, agent, shows("after"));
      const frames = browser.take();
      expect(frames.slice(0, 2).map(({ type }) => type)).toEqual(["hello", "hijack_state"]);
      expect(frames.map(({ screen, data }) => screen ?? data ?? "").join("")).toBe("before meanwhile after");
    }
  });

  it("says when a channel ends, which nobody is told", async () => {
    const { app, agent, browser } = await running();
    const before = app.ctx.rows("session_events");
    await send(app, agent, encodeFrame(CHANNEL_DATA, Buffer.from("rest"), FLAG_EOF));
    await send(app, agent, shows(""));
    await send(app, agent, shows("", CHANNEL_HTTP));
    await send(app, agent, encodeControl({ type: "close", channel: 1 }));
    await send(app, agent, encodeControl({ type: "resize", cols: 80, rows: 24 }));
    expect(browser.take()).toEqual([]);
    expect(app.ctx.rows("session_events")).toBe(before);
    expect(agent.closed).toEqual([]);
    expect(warnings).toMatchObject([]);
  });

  it("passes on what it sees of requests", async () => {
    const { app, agent, browser } = await running();
    const seen = { type: "http_req", id: "r1", method: "GET", url: "/" };
    await send(app, agent, about(seen));
    expect(browser.take()).toEqual([{ ...seen, _channel: "http" }]);
  });

  it("passes on what has names that objects have a use for", async () => {
    const { app, agent, browser } = await running();
    const seen = { type: "http_req", headers: { toString: 1, valueOf: 2 } };
    await send(app, agent, about(seen));
    expect(browser.take()).toEqual([{ ...seen, _channel: "http" }]);
  });

  it.each(EDGE.tunnel_http)("passes on what the Python Worker does of it: $name", async ({ payload, sent }) => {
    const { app, agent, browser } = await running();
    await send(app, agent, shows(payload, CHANNEL_HTTP));
    expect(browser.take()).toEqual(sent);
    expect(agent.closed).toEqual([]);
  });

  it.each(EDGE.to_agent)("is told what the Python Worker tells it: $name", ({ message, frame }) => {
    const told = frameForTunnel(message);
    expect(told && read(told)).toEqual(frame === null ? undefined : read(Buffer.from(frame, "hex")));
  });

  /** A frame's header, and what it says: the corpus keeps no order of the fields. */
  const read = (bytes: Uint8Array): unknown => {
    const [head, said] = [[...bytes.subarray(0, 2)], Buffer.from(bytes.subarray(2)).toString()];
    return [head, head[0] === CHANNEL_HTTP ? JSON.parse(said) : said];
  };

  it.each(ABOUT_REQUESTS)("passes on of what comes on the channel of the requests: $name", async (row) => {
    const { app, agent, browser } = await running();
    const before = app.ctx.rows("session_events");
    await send(app, agent, shows(row.payload, CHANNEL_HTTP));
    expect(browser.take()).toEqual(row.viewer);
    expect(app.ctx.rows("session_events")).toBe(before + row.viewer.length);
    expect(agent.closed).toEqual([]);
  });

  it("is written down as an event when it says nothing else", async () => {
    const { app, agent } = await running();
    await send(app, agent, about({ id: "r1" }));
    expect(app.store.listEventsSince("s1", 0, 10).at(-1)).toMatchObject({ type: "event", data: { id: "r1" } });
  });

  it.each([
    ["is no object", about([1]), "control payload must be a JSON object"],
    ["is no JSON", shows("{", CHANNEL_HTTP), "invalid control payload"],
    ["is about something else", about({ type: "worker_disconnected" }), "not about a request"],
    ["has a type that is none", about({ type: ["http_req"] }), "not about a request"],
    ["is more than a frame holds", about({ type: "http_req", body: "a".repeat(1_048_540) }), "not what a frame holds"],
    ["holds a number without end", shows('{"n": 1e999}', CHANNEL_HTTP), "not what a frame holds"],
    ["holds a number without beginning", shows('{"n": -1e999}', CHANNEL_HTTP), "not what a frame holds"],
    ["holds half a character", shows('{"s": "\\ud800"}', CHANNEL_HTTP), "not what a frame holds"],
    ["is no frame", Buffer.from("x"), "frame too short"],
    ["is no order", shows("7", CHANNEL_CONTROL), "control payload must be a JSON object"],
  ])("is not passed on when it %s, and the next one is", async (_name, frame, problem) => {
    const { app, agent, browser } = await running();
    const before = app.ctx.rows("session_events");
    await send(app, agent, frame);
    expect(app.ctx.rows("session_events")).toBe(before);
    expect(warnings).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_tunnel_frame_invalid" },
    ]);
    expect(JSON.stringify(warnings)).not.toContain(problem);
    await send(app, agent, shows("on"));
    expect(browser.take()).toEqual([{ type: "term", data: "on" }]);
  });

  it("says no more at once than the deployment allows", async () => {
    const { app, agent, browser } = await running({ MAX_WS_MESSAGE_BYTES: "4096" });
    await send(app, agent, shows("a".repeat(4094)));
    expect(browser.take()).toHaveLength(1);
    await send(app, agent, shows("a".repeat(4095)));
    expect(browser.take()).toEqual([]);
    expect(warnings).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_tunnel_frame_oversized", bytes: 4097 },
    ]);
  });

  it("speaks in bytes, and no other worker does", async () => {
    const { app, agent } = await running();
    await app.say(agent, "text");
    expect(agent.closed).toEqual([{ code: 1003, reason: "binary expected" }]);
    const worker = await app.worker();
    await send(app, worker, shows("bytes"));
    expect(worker.closed).toEqual([{ code: 1003, reason: "text expected" }]);
  });

  it("has an error logged without what it says", async () => {
    const { app, agent } = await running();
    await send(app, agent, encodeControl({ type: "error", message: "hunter2" }));
    expect(warnings).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_tunnel_agent_failed" },
    ]);
    expect(JSON.stringify(warnings)).not.toMatch(/hunter2|worker_id/);
  });

  it("does not have its faults hidden that are not the agent's", async () => {
    const { app, agent } = await running();
    app.ctx.db.exec("DROP TABLE session_events");
    await expect(send(app, agent, shows("x"))).rejects.toThrow("session_events");
  });
});

describe("who may type into a tunnel", () => {
  const states = (browser: FakeSocket) => browser.take().map(({ type, input_mode }) => [type, input_mode]);

  it("is everybody once it is open, unless the agent says otherwise", async () => {
    const { app, agent, browser } = await running();
    await send(app, agent, encodeControl({ type: "open" }));
    expect(states(browser)).toEqual([["hijack_state", "open"]]);
    await send(app, agent, encodeControl({ type: "open", input_mode: "hijack" }));
    expect(states(browser)).toEqual([["hijack_state", "hijack"]]);
    await send(app, agent, encodeControl({ type: "open", input_mode: "open" }));
    expect(states(browser)).toEqual([["hijack_state", "open"]]);
    await send(app, agent, encodeControl({ type: "open", input_mode: "both" }));
    await send(app, agent, encodeControl({ type: "resize", input_mode: "hijack" }));
    expect(states(browser)).toEqual([]);
  });

  // The snapshots of an agent are what the hosted server reads and a Worker does not.
  it.each(ABOUT_THE_TUNNEL.filter(({ name }) => name.includes("mode")))(
    "is what the hosted server makes of it: $name",
    async ({ payload, viewer }) => {
      const { app, agent, browser } = await running();
      await send(app, agent, encodeFrame(CHANNEL_CONTROL, Buffer.from(payload)));
      expect(browser.take()).toEqual(viewer.map((frame) => expect.objectContaining(frame)));
    },
  );

  it("does not change under whoever holds the keyboard", async () => {
    const { app, agent, browser } = await running();
    await app.say(browser, { type: "hijack_request" });
    browser.take();
    await send(app, agent, encodeControl({ type: "open", input_mode: "open" }));
    expect(states(browser)).toEqual([]);
    await send(app, agent, encodeControl({ type: "open", input_mode: "hijack" }));
    expect(states(browser)).toEqual([["hijack_state", "hijack"]]);
  });
});

describe("what the agent of a tunnel is sent", () => {
  it("is what was typed, and what was decided about a request, and nothing else", async () => {
    const { app, agent, browser } = await running();
    // Being paused means nothing to it, so the hijack is not refused for that.
    await app.say(browser, { type: "hijack_request" });
    expect(browser.take()).toContainEqual(expect.objectContaining({ type: "hijack_state", hijacked: true }));
    await app.say(browser, "ls é\r");
    expect(agent.bytes.splice(0)).toEqual(
      [encodeFrame(CHANNEL_DATA, Buffer.from("ls é\r"))].map((sent) => Buffer.from(sent)),
    );
    const [now, browserNow] = app.evict() as [FakeSocket, FakeSocket];
    const decision = { type: "http_action", id: "r1", action: "drop" };
    await app.say(browserNow, decision);
    const [sent, ...more] = now.bytes.splice(0) as [Buffer];
    expect(more).toEqual([]);
    const { channel, payload } = decodeFrame(sent);
    expect(channel).toBe(CHANNEL_HTTP);
    expect(JSON.parse(Buffer.from(payload).toString())).toMatchObject(decision);
    expect(now.sent).toEqual([]);
  });

  it("is let go when it cannot take it", async () => {
    const { app, agent, browser } = await running();
    await app.say(browser, { type: "hijack_request" });
    browser.take();
    agent.broken = true;
    await app.say(browser, "x");
    expect(agent.closed).toEqual([{ code: 1011, reason: "worker send failed" }]);
    expect(browser.takeTypes()).toContain("worker_disconnected");
  });

  it("comes back to a session that somebody holds", async () => {
    const { app, browser } = await running();
    await app.say(browser, { type: "hijack_request" });
    const next = await app.connect(PATH, { token: WORKER_TOKEN });
    expect([next.closed, next.sent, next.bytes]).toEqual([[], [], []]);
  });
});
