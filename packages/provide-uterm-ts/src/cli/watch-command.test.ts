//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts watch`, on a terminal and against a server. */

import { once } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import type { ReadStream, WriteStream } from "node:tty";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { type WebSocket, WebSocketServer } from "ws";
import { encodeControlFrame } from "../control-channel/index.ts";
import { startCommand } from "../testing/command.ts";
import { loadGolden } from "../testing/golden.ts";
import { keysOf, targetOf, WATCH_USAGE } from "./watch-command.ts";

const { files: FILES, tokens: TOKENS } = loadGolden<{
  files: { default: string; other: string };
  tokens: { name: string; argv: string[]; host: string; token: string | null }[];
}>("watch_golden.json");

const LEFT = "\x1b[?7h\x1b[?25h\x1b[?1049l";

/** A terminal, what is typed there, and what was drawn. */
function screen({ isTTY = true } = {}) {
  const modes: boolean[] = [];
  const input = Object.assign(new PassThrough(), { isTTY, setRawMode: (raw: boolean) => modes.push(raw) });
  const output = Object.assign(new PassThrough(), { isTTY: true, columns: 100, rows: 20 });
  let drawn = "";
  output.on("data", (data) => {
    drawn += data;
  });
  return {
    terminal: { input: input as unknown as ReadStream, output: output as unknown as WriteStream },
    input,
    output,
    modes,
    drawn: () => drawn,
    /** The last picture. */
    now: () => drawn.slice(drawn.lastIndexOf("\x1b[H")),
  };
}

/** A server that somebody watches. */
async function watchedServer() {
  const seen: IncomingMessage[] = [];
  const sockets: WebSocket[] = [];
  const http = createServer();
  const server = new WebSocketServer({ server: http });
  server.on("connection", (ws: WebSocket, request: IncomingMessage) => {
    seen.push(request);
    sockets.push(ws);
  });
  http.listen(0, "127.0.0.1");
  await once(http, "listening");
  onTestFinished(() => {
    for (const ws of sockets) {
      ws.terminate();
    }
    server.close();
    http.close();
  });
  return { url: `http://127.0.0.1:${(http.address() as AddressInfo).port}`, seen, sockets };
}

const asked = (id: string, url: string) =>
  encodeControlFrame({ _channel: "http", type: "http_req", id, method: "GET", url });

const { message_limits } = loadGolden<{ message_limits: { bytes: number; valid: boolean }[] }>(
  "tunnelclient_golden.json",
);

describe("watching", () => {
  it.each(message_limits)("checks --max-message-bytes $bytes before dialing", ({ bytes, valid }) => {
    const target = () => targetOf(["https://h/s/t", "--max-message-bytes", String(bytes)], {});
    if (valid) {
      expect(target().maxMessageBytes).toBe(bytes);
    } else {
      expect(target).toThrow("--max-message-bytes");
    }
  });

  it.each(["1.5", "1e4", "", "0x10"])("rejects %j as a message limit", (value) => {
    expect(() => targetOf(["https://h/s/t", "--max-message-bytes", value], {})).toThrow("--max-message-bytes");
  });

  it("applies the configured limit to the viewer connection", async () => {
    const { url, sockets } = await watchedServer();
    const { terminal, now } = screen();
    const { stop } = startCommand(["watch", "t1", "--server", url, "--max-message-bytes", "3"], {}, terminal);
    await vi.waitFor(() => expect(sockets).toHaveLength(1));
    const ws = sockets[0] as WebSocket;
    const closed = once(ws, "close");
    ws.send("éé");
    expect((await closed)[0]).toBe(1009);
    await vi.waitFor(() => expect(now()).toContain("Disconnected"));
    expect(await stop()).toBe(0);
  });

  it("shows what goes on in the tunnel until its viewer leaves", async () => {
    const { url, seen, sockets } = await watchedServer();
    const { terminal, input, output, modes, drawn, now } = screen();
    const { code } = startCommand(["watch", `${url}/app/inspect/t1?x=1`, "--token", "secret"], {}, terminal);
    await vi.waitFor(() => expect(now()).toContain(" t1  Connected  0 requests"));
    expect([seen[0]?.url, seen[0]?.headers.authorization]).toEqual(["/ws/browser/t1/term", "Bearer secret"]);
    sockets[0]?.send(Buffer.from([1, 2]));
    sockets[0]?.send(`output${asked("1", "/a")}${asked("2", "/b")}`);
    await vi.waitFor(() => expect(now()).toContain("Connected  2 requests"));
    expect(now()).toMatch(/> GET {5}\/a .*\r\n {2}GET {5}\/b /);
    input.write("jl");
    await vi.waitFor(() => expect(now()).toContain("layout=vertical"));
    expect(now()).toContain("> GET     /b ");
    Object.assign(output, { columns: 12, rows: 2 }).emit("resize");
    await vi.waitFor(() => expect(now()).toBe("\x1b[Huterm watch…\x1b[K\r\n  Method  U…\x1b[K\x1b[J"));
    input.write("q");
    expect(await code).toBe(0);
    expect(drawn().startsWith("\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[H")).toBe(true);
    expect(drawn().endsWith(LEFT)).toBe(true);
    expect(modes).toEqual([true, false]);
  });

  it("goes on showing what there was when the tunnel ends", async () => {
    const { url, sockets } = await watchedServer();
    const { terminal, now, drawn } = screen();
    const { stop } = startCommand(["watch", "t1", "--server", `${url}/`, "--token", "x"], {}, terminal);
    await vi.waitFor(() => expect(sockets).toHaveLength(1));
    sockets[0]?.send(asked("1", "/a"));
    sockets[0]?.close();
    await vi.waitFor(() => expect(now()).toContain(" t1  Disconnected  1 requests"));
    expect(now()).toContain("> GET     /a ");
    expect(await stop()).toBe(0);
    expect(drawn().endsWith(LEFT)).toBe(true);
  });

  it("says why the server has ended it", async () => {
    const { url, sockets } = await watchedServer();
    const { terminal, now } = screen();
    const { stop } = startCommand(["watch", "t1", "--server", url, "--token", "x"], {}, terminal);
    await vi.waitFor(() => expect(sockets).toHaveLength(1));
    sockets[0]?.close(4401, "your sign-in has ended");
    await vi.waitFor(() => expect(now()).toContain(" t1  Disconnected (your sign-in has ended)  0 requests"));
    expect(await stop()).toBe(0);
  });

  it("says why it cannot see one, and never the token", async () => {
    const http = createServer((_, response) => response.writeHead(403).end('{"detail": "insufficient privileges"}'));
    http.listen(0, "127.0.0.1");
    await once(http, "listening");
    onTestFinished(() => void http.close());
    const { terminal, input, now, drawn } = screen();
    const url = `http://127.0.0.1:${(http.address() as AddressInfo).port}`;
    const { code } = startCommand(["watch", "t1", "-s", url, "--token", "secret"], {}, terminal);
    await vi.waitFor(() => expect(now()).toContain("Disconnected (insufficient privileges)"));
    expect(drawn()).not.toContain("secret");
    input.end();
    expect(await code).toBe(0);
  });

  it("draws no faster than the terminal takes it", async () => {
    const { url } = await watchedServer();
    const { terminal, input, output } = screen();
    const waiting: (() => void)[] = [];
    const written: string[] = [];
    output.write = ((text: string, done?: () => void) => {
      written.push(text);
      waiting.push(done ?? (() => undefined));
      return true;
    }) as typeof output.write;
    const { code } = startCommand(["watch", "t1", "-s", url], {}, terminal);
    await vi.waitFor(() => expect(written).toHaveLength(2));
    input.write("l");
    input.write("l");
    await new Promise((resolve) => setImmediate(resolve));
    expect(written).toHaveLength(2);
    waiting[1]?.();
    expect(written).toHaveLength(3);
    expect(written[2]).toContain("layout=modal");
    input.write("l");
    input.write("q");
    await vi.waitFor(() => expect(written.at(-1)).toBe(LEFT));
    waiting[2]?.();
    waiting.at(-1)?.();
    expect(await code).toBe(0);
    expect(written).toHaveLength(4);
  });

  it("is for terminals", async () => {
    const { terminal, modes } = screen({ isTTY: false });
    const { code, said } = startCommand(["watch", "t1", "-s", "http://x"], {}, terminal);
    expect(await code).toBe(1);
    expect([said, modes]).toEqual([["uterm-ts watch: this has to be started in a terminal"], []]);
  });
});

describe("what is asked for", () => {
  it.each([
    [[], "one TUNNEL is needed"],
    [["a", "b"], "one TUNNEL is needed"],
    [["a"], "--server is needed with the ID of a tunnel"],
    [["a", "--server", ""], "--server is needed with the ID of a tunnel"],
    [["a/../b", "-s", "http://x"], "TUNNEL names no tunnel"],
    [["https://x/other"], "TUNNEL names no tunnel"],
    [["a", "-s", "http://u:p@x"], "the server must be an http:// or https:// URL"],
    [["ftp://x/s/a"], "the server must be an http:// or https:// URL"],
    [["a", "-s", "http://x", "--layout", "round"], '--layout must be one of horizontal, vertical, modal, got "round"'],
    [["a", "--display-name", "x"], "Unknown option '--display-name'"],
  ])("cannot be %j", async (argv, complaint) => {
    const { code, said } = startCommand(["watch", ...argv]);
    expect(await code).toBe(2);
    expect(said[0]).toContain(complaint);
    expect(said[1]).toBe(WATCH_USAGE);
  });

  it("is a tunnel of the server that is named, or else of its link", () => {
    const urlOf = (...argv: string[]) => targetOf(argv, {}).url;
    expect(urlOf("t", "-s", "HTTPS://h/base//")).toBe("wss://h/base/ws/browser/t/term");
    expect(urlOf("https://u:p@h:8443/s/t?token=1")).toBe("wss://h:8443/ws/browser/t/term");
    expect(urlOf("https://h/s/t", "-s", "http://i")).toBe("ws://i/ws/browser/t/term");
  });

  it.each(TOKENS)("is asked with the token that is for it: $name", ({ argv, host, token }) => {
    const directory = mkdtempSync(join(tmpdir(), "watch-"));
    onTestFinished(() => rmSync(directory, { recursive: true }));
    mkdirSync(join(directory, ".uterm"));
    const paths = { "{default}": join(directory, ".uterm", "session_token"), "{other}": join(directory, "other") };
    writeFileSync(paths["{default}"], `${FILES.default}\n`);
    writeFileSync(paths["{other}"], `${FILES.other}\n`);
    vi.stubEnv("HOME", directory);
    onTestFinished(() => void vi.unstubAllEnvs());
    const target = targetOf(
      argv.map((word) => word.replace(/^\{\w+\}/, (name) => paths[name as keyof typeof paths])),
      {},
    );
    expect({ host: new URL(target.url).hostname, token: target.token ?? null }).toEqual({
      host: host.includes(":") ? `[${host}]` : host,
      token,
    });
  });
});

describe("the keys", () => {
  it.each([
    ["lfkjq", ["layout", "filter", "up", "down", "quit"]],
    ["\x03\r\n", ["quit", "enter", "enter"]],
    ["\x1b[A\x1b[B\x1bOA\x1bOBj", ["up", "down", "up", "down", "down"]],
    ["\x1b", ["escape"]],
    ["\x1b\x1b", ["escape", "escape"]],
    // A mouse report, a function key and an arrow with Ctrl: no part of them is a key.
    ["\x1b[<0;1;1M\x1b[17~\x1b[1;5Aj", ["down"]],
    ["\x1b[", []],
    ["\x1b[12", []],
    ["\x1bO", []],
    ["xyz\xff\x00", []],
    ["", []],
  ])("in %j are %j", (typed, keys) => {
    expect(keysOf(typed)).toEqual(keys);
  });
});
