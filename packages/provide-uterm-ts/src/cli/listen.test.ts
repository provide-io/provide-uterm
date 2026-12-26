//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A terminal server for those who have telnet: who gets in, and what the server is told. */

import { once } from "node:events";
import { type AddressInfo, connect, createServer, type Socket } from "node:net";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { type WebSocket, WebSocketServer } from "ws";
import { ControlFrameDecoder, encodeTerminalData } from "../control-channel/index.ts";
import { startCommand } from "../testing/command.ts";
import { LISTEN_USAGE } from "./listen.ts";

const IAC = 255;

/** A port nobody has: the command wants one named. */
async function freePort(): Promise<number> {
  const probe = createServer().listen(0, "127.0.0.1");
  await once(probe, "listening");
  const { port } = probe.address() as AddressInfo;
  await new Promise((resolve) => probe.close(resolve));
  return port;
}

/** A terminal server, and what it was told on each WebSocket. */
async function terminal() {
  const calls: { ws: WebSocket; url: string; typed(): string }[] = [];
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 });
  server.on("connection", (ws, request) => {
    const decoder = new ControlFrameDecoder();
    let typed = "";
    ws.on("message", (data: Buffer) => {
      for (const chunk of decoder.feed(data.toString("utf8"))) {
        if (chunk.kind === "data") {
          typed += chunk.data;
        }
      }
    });
    calls.push({ ws, url: String(request.url), typed: () => typed });
  });
  await once(server, "listening");
  onTestFinished(async () => {
    for (const { ws } of calls) {
      ws.terminate();
    }
    await new Promise((resolve) => server.close(resolve));
  });
  const { port } = server.address() as AddressInfo;
  return { calls, port, url: `ws://127.0.0.1:${port}/term` };
}

/** Listen for `url`, on this machine alone. */
async function listen(url: string, ...more: string[]) {
  const command = startCommand(["listen", url, "--bind=127.0.0.1", ...more]);
  await command.up;
  return command;
}

/** Somebody with telnet. */
async function telnet(port: number): Promise<{ socket: Socket; seen(): string }> {
  const socket = connect(port, "127.0.0.1");
  let seen = "";
  socket.on("data", (data: Buffer) => {
    seen += data.toString("latin1");
  });
  socket.on("error", () => undefined);
  onTestFinished(() => void socket.destroy());
  await once(socket, "connect");
  return { socket, seen: () => seen };
}

describe("uterm-ts listen", () => {
  it("gives a telnet client a terminal, in its own colours and line ends", async () => {
    const { calls, port: upstream, url } = await terminal();
    const port = await freePort();
    const command = await listen(`${url}?key=hunter2`, `--port=${port}`); // pragma: allowlist secret
    expect(command.printed).toEqual([
      `uterm listen  telnet://127.0.0.1:${port}  ->  ws://127.0.0.1:${upstream}/term?***`,
    ]);
    const { socket, seen } = await telnet(port);
    socket.write(Buffer.from([IAC, 250, 24, 0, ...Buffer.from("xterm-256color"), IAC, 240, IAC, 250, 39, 0, IAC, 240]));
    socket.write(Buffer.from([0x68, IAC, IAC, 0x69]));
    await vi.waitFor(() => expect(calls[0]?.typed()).toBe("h\xffi"));
    expect(calls[0]?.url).toBe("/term?key=hunter2&colormode=256");
    calls[0]?.ws.send(encodeTerminalData("one\ntwo"));
    await vi.waitFor(() => expect(seen()).toMatch(/one\r\ntwo$/));

    const gone = once(socket, "close");
    expect(await command.stop()).toBe(0);
    await gone;
    await expect(telnet(port)).rejects.toThrow();
  });

  it("asks a telnet client nothing when told not to, and shows it what it can read", async () => {
    const { calls, url } = await terminal();
    const port = await freePort();
    await listen(url, "-p", String(port), "--no-iac-negotiate", "--text-encoding=IBM437", "--color-mode=16");
    const { seen } = await telnet(port);
    await vi.waitFor(() => expect(calls[0]?.url).toBe("/term"));
    calls[0]?.ws.send(encodeTerminalData("\x1b[38;2;255;0;0m\u2500"));
    await vi.waitFor(() => expect(seen()).toMatch(/^\x1b\[\d+m\xc4$/));
  });

  it("opens itself to the network only when told to", async () => {
    const { url } = await terminal();
    const port = await freePort();
    const refused = startCommand(["listen", url, `--port=${port}`]);
    expect(await refused.code).toBe(1);
    expect(refused.printed).toEqual([]);
    expect(refused.said.join()).toMatch(/^uterm-ts listen: refusing to start an/);
    await expect(telnet(port)).rejects.toThrow();

    const open = startCommand(["listen", url, `--port=${port}`, "--allow-unauthenticated-telnet"]);
    await open.up;
    expect(open.printed[0]).toContain(`telnet://0.0.0.0:${port}`);
  });

  it("has no SSH, which `uterm gateway` is for", async () => {
    const { url } = await terminal();
    for (const option of ["--ssh-port=1", "--server-key=k", "--authorized-keys=k", "--allow-unauthenticated-ssh"]) {
      const command = startCommand(["listen", url, option]);
      expect(await command.code).toBe(2);
      expect(command.said[1]).toBe(LISTEN_USAGE);
    }
    expect(LISTEN_USAGE).not.toMatch(/ssh|key/);
  });

  it.each([
    [[], "one WS_URL is needed"],
    [["ws://h/", "ws://i/"], "one WS_URL is needed"],
    [["http://user:hunter2@h/"], "WS_URL must be a ws:// or wss:// URL without a fragment"], // pragma: allowlist secret
    [["ws://h/#there"], "WS_URL must be a ws:// or wss:// URL without a fragment"],
    [["nothing"], "WS_URL must be a ws:// or wss:// URL without a fragment"],
    [["ws://h/", "--port=0"], '--port must be a number from 1 to 65535, got "0"'],
    [["ws://h/", "--port=x"], '--port must be a number from 1 to 65535, got "x"'],
    [["ws://h/", "--color-mode=8"], '--color-mode must be passthrough, 256, 16, got "8"'],
    [["ws://h/", "--text-encoding=ebcdic"], '--text-encoding must be latin-1, cp437 or utf-8, got "ebcdic"'],
  ] as [string[], string][])("cannot be called with %j", async (argv, why) => {
    const command = startCommand(["listen", ...argv]);
    expect(await command.code).toBe(2);
    expect(command.said).toEqual([why, LISTEN_USAGE]);
  });
});
