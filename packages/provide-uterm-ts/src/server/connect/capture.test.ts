//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A login that runs already, watched over the sockets of the capture library. */

import { existsSync, statSync, writeFileSync } from "node:fs";
import type { Socket } from "node:net";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { expect, it, onTestFinished, vi } from "vitest";
import {
  CHANNEL_CONNECT,
  CHANNEL_GEOMETRY,
  CHANNEL_INPUT,
  CHANNEL_STATS,
  CHANNEL_STDIN,
  CHANNEL_STDOUT,
  MAX_CAPTURE_FRAME_BYTES,
} from "../../pty/index.ts";
import { captureFrame as frame, listener, produce, socketFolder } from "../../testing/capture-peer.ts";
import { recording } from "../../testing/recording-logger.ts";
import { CaptureConnector } from "./capture.ts";
import { UnixServer } from "./unix-server.ts";

const out = (text: string | Uint8Array) => frame(CHANNEL_STDOUT, text);
const size = (cols: number, rows: number) => {
  const payload = Buffer.alloc(4);
  payload.writeUInt16BE(cols);
  payload.writeUInt16BE(rows, 2);
  return frame(CHANNEL_GEOMETRY, payload);
};

/** A capture that is listened for, of 20 by 3 unless told otherwise. */
async function captured(config: Record<string, unknown> = {}) {
  const folder = socketFolder();
  const path = join(folder, "c.sock");
  const log = recording();
  const settings = { socket_path: path, cols: 20, rows: 3, ...config };
  const connector = new CaptureConnector("pam-ann-capture-7-1", settings, log.logger);
  onTestFinished(() => connector.stop());
  await connector.start();
  const said: Record<string, unknown>[] = [];
  /** Wait for `count` more messages. */
  const poll = (count = 1) =>
    vi.waitFor(async () => {
      said.push(...(await connector.pollMessages()));
      expect(said.length).toBeGreaterThanOrEqual(count);
      return said.splice(0);
    });
  const say = async (...frames: Uint8Array[]) => {
    await produce(path, ...frames);
    return poll();
  };
  const screen = async () => {
    const { screen: drawn } = await connector.getSnapshot();
    return String(drawn)
      .replaceAll(/\x1b[^A-Za-z]*[A-Za-z]/g, "")
      .split("\n")
      .map((row) => row.trimEnd());
  };
  return { connector, folder, path, log, settings, say, poll, screen };
}

it("shows what the login draws, and hands it on", async () => {
  const { connector, say, screen } = await captured();
  expect(connector.isConnected()).toBe(true);
  expect(await say(out("one\ntwo\r\n"))).toEqual([{ type: "term", data: "one\r\ntwo\r\n" }]);
  expect(await screen()).toEqual(["one", "two", ""]);
  const snapshot = await connector.getSnapshot();
  expect(snapshot).toMatchObject({
    type: "snapshot",
    cursor: { x: 0, y: 2 },
    cols: 20,
    rows: 3,
    cursor_at_end: true,
    has_trailing_space: false,
    prompt_detected: null,
    ts: expect.any(Number),
  });
  expect(snapshot.screen_hash).toMatch(/^[0-9a-f]{32}$/);
  expect(await connector.pollMessages()).toEqual([]);
  expect(await connector.handleControl()).toEqual([]);
  expect(await connector.setMode("hijack")).toEqual([{ type: "worker_hello", input_mode: "hijack" }]);
});

it("joins a character that two frames share", async () => {
  const { say } = await captured();
  const [first, second] = [Buffer.from("é").subarray(0, 1), Buffer.from("é").subarray(1)];
  expect(await say(out(Buffer.concat([Buffer.from("a"), first])), out(second))).toEqual([{ type: "term", data: "aé" }]);
});

it("says what it has seen", async () => {
  const { connector, path, say } = await captured();
  const told = (rest: string) => `CaptureConnector socket='${path}' connected=${rest}`;
  expect(await connector.getAnalysis()).toBe(
    told("True buffer_len=0 stdin_keystrokes=0 outbound_connections=0 shim[no report yet]"),
  );
  const connects = Array.from({ length: 101 }, (_, i) => frame(CHANNEL_CONNECT, `host-${i}`));
  await say(
    ...connects,
    frame(CHANNEL_CONNECT, "x".repeat(2000)),
    frame(CHANNEL_STDIN, "k"),
    frame(CHANNEL_STDIN, "k"),
    frame(CHANNEL_STATS, "d".repeat(300)),
    frame(0x7f, "of a library to come"),
    out("héy"),
  );
  await connector.stop();
  expect(await connector.getAnalysis()).toBe(
    `${told("False buffer_len=3 stdin_keystrokes=2 outbound_connections=100")} shim[${"d".repeat(200)}] recent_connect='${"x".repeat(1024)}'`,
  );
  expect(connector.isConnected()).toBe(false);
});

it("follows the size of the terminal, and draws again what the old one cut off", async () => {
  const { connector, say, screen } = await captured({ cols: 4 });
  await say(out("\x1b[2Jold\x1b[2J\x1b[Habcdefgh"));
  // Several at once are one, and one that cannot be is none.
  const messages = await say(size(9, 2), size(10, 2), size(0, 5), out("!"));
  expect(messages.map(({ type }) => type)).toEqual(["term", "snapshot"]);
  expect(messages[1]).toMatchObject({ cols: 10, rows: 2 });
  expect(await screen()).toEqual(["abcdefgh!", ""]);
  expect(await connector.getSnapshot()).toMatchObject({ cols: 10, rows: 2 });
  // The one it has already is no change.
  expect(await say(size(10, 2), out("?"))).toEqual([{ type: "term", data: "?" }]);
});

it.each(["\x1b[2J", "\x1b[?1049h", "\x1bc"])("draws again from the last full clear: %j", async (clear) => {
  const { say, screen } = await captured();
  await say(out(`gone${clear}\x1b[Hthere`), out("!"), size(21, 3));
  expect(await screen()).toEqual(["there!", "", ""]);
});

it("keeps the rows that scroll away once it is asked to, and none twice", async () => {
  const { connector, say } = await captured({ rows: 2 });
  await say(out("0\n1\n2\n"));
  expect(connector.scrollback()).toEqual([]);
  connector.keepScrollback(3, ["before", "of before"]);
  await say(out("3\n4\n"));
  expect(connector.scrollback()).toEqual(["of before", "2", "3"]);
  await say(size(30, 2));
  expect(connector.scrollback()).toEqual(["of before", "2", "3"]);
  await say(out(Array.from({ length: 20 }, (_, i) => `n${i}\n`).join("")));
  expect(connector.scrollback()).toEqual(["n16", "n17", "n18"]);
  connector.keepScrollback(0, []);
  await say(out("x\ny\n"));
  expect(connector.scrollback()).toEqual([]);
  // However many are asked for.
  connector.keepScrollback(200_000, Array(100_001).fill("r"));
  expect(connector.scrollback()).toHaveLength(100_000);
});

it("draws no screen of before that no terminal can have", async () => {
  const { connector, screen, log } = await captured();
  connector.restoreScreen("wide", 2049, 3);
  expect(await screen()).toEqual(["", "", ""]);
  expect(log.events("capture_state_screen_refused")).toEqual([
    { session_id: "pam-ann-capture-7-1", cols: 2049, rows: 3 },
  ]);
});

it("goes on from a screen of before", async () => {
  const first = await captured({ rows: 2 });
  await first.say(out("\x1b[31mred\x1b[0m\nplain"));
  const { screen } = await first.connector.getSnapshot();
  const { connector, say, screen: shown } = await captured();
  connector.keepScrollback(5, ["kept"]);
  connector.restoreScreen(String(screen), 20, 2);
  const again = await connector.getSnapshot();
  expect(again).toMatchObject({ screen, cols: 20, rows: 2 });
  expect(connector.scrollback()).toEqual(["kept"]);
  await say(out("!\nmore"));
  expect(await shown()).toEqual(["plain!", "more"]);
  expect(connector.scrollback()).toEqual(["kept", "red"]);
  await say(size(21, 3));
  expect(await shown()).toEqual(["red", "plain!", "more"]);
});

it("forgets all of it when cleared", async () => {
  const { connector, say, poll, path, screen } = await captured({ rows: 2 });
  connector.keepScrollback(5, []);
  await say(out("a\nb\nc"));
  expect(await connector.clear()).toEqual([{ type: "term", data: "" }]);
  expect(connector.scrollback()).toEqual([]);
  expect(await screen()).toEqual(["", ""]);
  expect(await connector.getAnalysis()).toContain("buffer_len=0 ");
  await produce(path, out("d\ne\nf"));
  await poll();
  expect(connector.scrollback()).toEqual(["d"]);
});

it("passes keystrokes on, and connects again to one that hung up", async () => {
  const { connector, folder, path } = await captured({ stdin_socket_path: "later" });
  const stdin = join(folder, "i.sock");
  // Nobody is there yet.
  expect(await connector.handleInput("lost")).toEqual([]);
  expect(connector.reconfigure({ socket_path: path, stdin_socket_path: stdin })).toBe(true);
  const first = await listener(stdin);
  await connector.handleInput("ab");
  await connector.handleInput("ü");
  await vi.waitFor(() => expect(first.heard()).toBe("abü"));
  expect(first.sockets).toHaveLength(1);
  await first.stop();
  const second = await listener(stdin);
  await vi.waitFor(async () => {
    await connector.handleInput("c");
    expect(second.heard()).toMatch(/^c+$/);
  });
  // An admin who takes the path away takes the way to the program.
  connector.reconfigure({ socket_path: path });
  await vi.waitFor(() => expect(second.sockets[0]?.destroyed).toBe(true));
  const heard = second.heard();
  await connector.handleInput("d");
  expect(second.heard()).toBe(heard);
});

it("waits only so long for a program that takes no keystrokes", async () => {
  const folder = socketFolder();
  const stdin = join(folder, "i.sock");
  const far = await UnixServer.listen(stdin, { mode: 0o600, maxConnections: 5, onConnection: (s) => s.pause() });
  onTestFinished(() => far.close());
  const { connector } = await captured({ stdin_socket_path: stdin, connect_timeout_s: 0.05 });
  const started = performance.now();
  await connector.handleInput("x".repeat(4 * 1024 * 1024));
  expect(performance.now() - started).toBeLessThan(2000);
});

it("types to nobody once it was stopped", async () => {
  const folder = socketFolder();
  const stdin = join(folder, "i.sock");
  const far = await listener(stdin);
  const { connector } = await captured({ stdin_socket_path: stdin });
  const typing = connector.handleInput("late");
  await connector.stop();
  await typing;
  await connector.handleInput("later");
  expect(far.heard()).toBe("");
});

it("takes no keystroke socket from a producer, which nobody can vouch for", async () => {
  const { connector, folder, path, log, say } = await captured();
  const announce = (to: string) => frame(CHANNEL_INPUT, to);
  await say(announce(join(folder, "c.stdin.sock")), announce("/run/other.sock"), announce(""), announce("x"), out("."));
  expect(log.lines).toEqual([
    {
      level: "warn",
      event: "capture_input_refused",
      fields: { session_id: expect.any(String), reason: "peer_unverifiable" },
    },
    { level: "warn", event: "capture_input_refused", fields: { session_id: expect.any(String), reason: "path" } },
  ]);
  // One that an admin has set is not argued with.
  connector.reconfigure({ socket_path: path, stdin_socket_path: "/run/admin.sock" });
  await say(announce("/run/other.sock"), out("."));
  expect(log.lines).toHaveLength(2);
});

it("takes a size while it runs, once for each time it is configured", async () => {
  const { connector, path, say, settings } = await captured();
  expect(connector.reconfigure({ ...settings, cols: 30 })).toBe(true);
  expect(await connector.getSnapshot()).toMatchObject({ cols: 30, rows: 3 });
  expect(connector.reconfigure({ ...settings, cols: 30, rows: "4" })).toBe(true);
  expect(await connector.getSnapshot()).toMatchObject({ cols: 30, rows: 4 });
  await say(size(40, 5));
  // The terminal knows better than what was configured before.
  connector.reconfigure({ socket_path: path });
  expect(await connector.getSnapshot()).toMatchObject({ cols: 40, rows: 5 });
});

it("waits for a restart for another socket, or another mode of it", async () => {
  const { connector, path, folder, settings } = await captured();
  expect(connector.reconfigure({ ...settings, socket_path: join(folder, "d.sock"), cols: 99 })).toBe(false);
  expect(connector.reconfigure({ ...settings, socket_mode: 0o660, cols: 99 })).toBe(false);
  expect(await connector.getSnapshot()).toMatchObject({ cols: 20 });
  expect(connector.reconfigure({ socket_path: path, socket_mode: 0o600 })).toBe(true);
});

it.each([
  [{ socket_path: undefined }, "CaptureConnector requires 'socket_path' in connector_config"],
  [{ zeta: 1, b: 2 }, "unknown config keys for CaptureConnector: ['b', 'zeta']"],
  [{ socket_path: 7 }, "socket_path must be a string"],
  [{ stdin_socket_path: {} }, "stdin_socket_path must be a string"],
  [{ socket_path: "c.sock" }, "socket path must be an absolute path"],
  [{ cols: 0 }, "cols must be a whole number between 1 and 2048"],
  [{ rows: 2049 }, "rows must be a whole number between 1 and 2048"],
  [{ rows: "tall" }, "rows must be a whole number between 1 and 2048"],
  [{ socket_mode: 0o666 }, "capture socket mode must be 0o600 or 0o660"],
  [{ socket_mode: true }, "capture socket mode must be 0o600 or 0o660"],
  [{ connect_timeout_s: 0 }, "connect_timeout_s must be a number above 0 and up to 3600"],
  [{ connect_timeout_s: 3601 }, "connect_timeout_s must be a number above 0 and up to 3600"],
  [{ connect_timeout_s: "soon" }, "connect_timeout_s must be a number above 0 and up to 3600"],
])("is not made of %j", (config, message) => {
  const all = Object.fromEntries(
    Object.entries({ socket_path: "/c.sock", ...config }).filter(([, v]) => v !== undefined),
  );
  expect(() => new CaptureConnector("s1", all, recording().logger)).toThrow(new Error(message));
});

it("is made of the largest and the longest, and of nothing but a socket", async () => {
  const make = (config: object) =>
    new CaptureConnector("s1", { socket_path: "/c.sock", ...config }, recording().logger);
  const largest = make({ cols: 2048, rows: 1, connect_timeout_s: 3600, input_mode: "open", stdin_socket_path: null });
  expect(await largest.getSnapshot()).toMatchObject({ cols: 2048, rows: 1 });
  expect(await make({}).getSnapshot()).toMatchObject({ cols: 80, rows: 24 });
});

it("ends a producer that claims too much, and hears the next", async () => {
  const { path, log, say } = await captured();
  const header = Buffer.from([CHANNEL_STDOUT, 0, 0, 0, 0]);
  header.writeUInt32BE(MAX_CAPTURE_FRAME_BYTES + 1, 1);
  await produce(path, header).catch(() => undefined);
  await vi.waitFor(() =>
    expect(log.lines).toEqual([{ level: "warn", event: "capture_frame_too_large", fields: { path } }]),
  );
  expect(await say(out("next"))).toEqual([{ type: "term", data: "next" }]);
});

it("says at each doubling how much was dropped for want of a reader", async () => {
  const { path, log } = await captured();
  await produce(path, Buffer.concat(Array.from({ length: 4096 + 5 }, () => out("x"))));
  await vi.waitFor(() =>
    expect(log.lines.map(({ event, fields }) => [event, fields.dropped])).toEqual(
      [1, 2, 4].map((dropped) => ["capture_backpressure_drop_oldest", dropped]),
    ),
  );
});

it.each([undefined, 0o600, 0o660])("lets in only whom its mode names: %o", async (mode) => {
  const umask = process.umask();
  const { path, connector } = await captured(mode === undefined ? {} : { socket_mode: mode });
  expect(statSync(path).mode & 0o777).toBe(mode ?? 0o600);
  expect(process.umask()).toBe(umask);
  await connector.stop();
  expect(existsSync(path)).toBe(false);
  // Twice is once.
  await connector.stop();
});

it("takes the place of a socket nobody listens on, and of no other", async () => {
  const folder = socketFolder();
  const path = join(folder, "c.sock");
  const make = () => new CaptureConnector("s1", { socket_path: path }, recording().logger);
  // Left behind: its file outlives the one who listened.
  const { spawnSync } = await import("node:child_process");
  const dies = `require("net").createServer().listen(process.argv[1], () => process.kill(process.pid, "SIGKILL"))`;
  spawnSync(process.execPath, ["-e", dies, path], { env: {} });
  expect(existsSync(path)).toBe(true);
  const connector = make();
  onTestFinished(() => connector.stop());
  await connector.start();
  await expect(make().start()).rejects.toThrow("EADDRINUSE");
  await produce(path, out("still served"));
  await vi.waitFor(async () => expect(await connector.pollMessages()).toHaveLength(1));
  await connector.stop();
  writeFileSync(path, "a file");
  await expect(make().start()).rejects.toThrow("EADDRINUSE");
  expect(existsSync(path)).toBe(true);
});

it("takes a connection that breaks for one that ended", async () => {
  const log = recording();
  let serve = (_socket: Socket) => {};
  const listen = vi.spyOn(UnixServer, "listen").mockImplementation(async (_path, { onConnection }) => {
    serve = onConnection;
    return { close: async () => undefined } as UnixServer;
  });
  onTestFinished(() => listen.mockRestore());
  const connector = new CaptureConnector("s1", { socket_path: "/c.sock" }, log.logger);
  await connector.start();
  const broken = new PassThrough();
  serve(broken as unknown as Socket);
  broken.write(out("all of it").subarray(0, 7));
  await vi.waitFor(() => expect(broken.readableLength).toBe(0));
  broken.destroy(new Error("ECONNRESET"));
  await new Promise(setImmediate);
  expect(await connector.pollMessages()).toEqual([]);
  expect(log.lines).toEqual([]);
});
