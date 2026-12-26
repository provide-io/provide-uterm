//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A terminal server for those who have telnet or SSH: who gets in, and what the server is told. */

import { once } from "node:events";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { type AddressInfo, connect, createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import ssh2, { Client } from "ssh2";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { type WebSocket, WebSocketServer } from "ws";
import { ControlFrameDecoder, encodeTerminalData } from "../control-channel/index.ts";
import { generateHostKey } from "../gateway/index.ts";
import { startCommand } from "../testing/command.ts";
import { LISTEN_USAGE } from "./listen.ts";

const IAC = 255;

/** A port nobody has: with 0 a listener is off, so one has to be named. */
async function freePort(): Promise<number> {
  const probe = createServer().listen(0, "127.0.0.1");
  await once(probe, "listening");
  const { port } = probe.address() as AddressInfo;
  await new Promise((resolve) => probe.close(resolve));
  return port;
}

/** A terminal server, and what it was told on each WebSocket. */
async function terminal() {
  const calls: { ws: WebSocket; url: string; frames: Record<string, unknown>[]; typed(): string }[] = [];
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 });
  server.on("connection", (ws, request) => {
    const decoder = new ControlFrameDecoder();
    const frames: Record<string, unknown>[] = [];
    let typed = "";
    ws.on("message", (data: Buffer) => {
      for (const chunk of decoder.feed(data.toString("utf8"))) {
        if (chunk.kind === "control") {
          frames.push(chunk.control);
        } else {
          typed += chunk.data;
        }
      }
    });
    calls.push({ ws, url: String(request.url), frames, typed: () => typed });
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

/** A file with `text`, that its owner alone can read unless `mode` says otherwise. */
function fileOf(text: string, mode = 0o600): string {
  const root = mkdtempSync(join(tmpdir(), "uterm-listen-"));
  onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const path = join(root, "file");
  writeFileSync(path, text);
  chmodSync(path, mode);
  return path;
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

/** Somebody with SSH, once let in: a shell, and the key the server showed. */
async function ssh(port: number, credentials: ssh2.ConnectConfig) {
  const client = new Client();
  onTestFinished(() => void client.destroy());
  let hostKey = "";
  client.connect({
    host: "127.0.0.1",
    port,
    username: "u",
    hostVerifier: (key: Buffer) => {
      hostKey = key.toString("base64");
      return true;
    },
    ...credentials,
  });
  await once(client, "ready");
  const stream = await new Promise<ssh2.ClientChannel>((resolve, reject) => {
    client.shell({ term: "xterm-256color" }, (error, opened) => (error ? reject(error) : resolve(opened)));
  });
  let seen = "";
  const closed = once(stream, "close");
  stream.on("data", (data: Buffer) => {
    seen += data.toString("latin1");
  });
  return { stream, closed, hostKey, seen: () => seen };
}

/** The public half of `key`, as `authorized_keys` has it. */
function publicKey(key: string): string {
  const { type, getPublicSSH } = ssh2.utils.parseKey(key) as ssh2.ParsedKey;
  return `${type} ${getPublicSSH.call(ssh2.utils.parseKey(key)).toString("base64")}`;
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

  it("gives an SSH client a terminal, and says to the server who it is", async () => {
    const { calls, port: upstream, url } = await terminal();
    const [port, sshPort] = [await freePort(), await freePort()];
    const [host, alice] = [generateHostKey("host"), generateHostKey("alice")];
    const keys = fileOf(`subject="user:alice",claim-team="ops" ${publicKey(alice)}\n`);
    const command = await listen(
      url,
      `--port=${port}`,
      `--ssh-port=${sshPort}`,
      `--server-key=${fileOf(host)}`,
      `--authorized-keys=${keys}`,
      "--text-encoding=utf-8",
    );
    expect(command.printed[1]).toBe(
      `uterm listen  ssh://127.0.0.1:${sshPort}     ->  ws://127.0.0.1:${upstream}/term   [pubkey: ${keys} (optional)]`,
    );
    const { stream, closed, hostKey, seen } = await ssh(sshPort, { privateKey: alice });
    expect(`ssh-ed25519 ${hostKey}`).toBe(publicKey(host));
    stream.write("hi");
    await vi.waitFor(() => expect(calls[0]?.typed()).toBe("hi"));
    expect(calls[0]?.url).toBe("/term?colormode=256");
    expect(calls[0]?.frames[0]).toMatchObject({
      type: "identity",
      subject: "user:alice",
      claims: { team: "ops" },
      transport: "ssh",
      fingerprint: expect.stringMatching(/^SHA256:/),
    });
    calls[0]?.ws.send(encodeTerminalData("\u2500\n"));
    await vi.waitFor(() => expect(seen()).toBe("\xe2\x94\x80\n"));
    calls[0]?.ws.close(1000);
    await closed;

    // Somebody else gets in as well, and is nobody.
    const other = await ssh(sshPort, { password: "any" }); // pragma: allowlist secret
    await vi.waitFor(() => expect(calls[1]?.frames.map(({ type }) => type)).toEqual(["hello"]));
    other.stream.end();
    await other.closed;
  });

  it("lets in only whom it knows, when told to", async () => {
    const { calls, url } = await terminal();
    const sshPort = await freePort();
    const alice = generateHostKey("alice");
    const keys = fileOf(`${publicKey(alice)}\n`);
    const { printed } = await listen(
      url,
      "--port=0",
      `--ssh-port=${sshPort}`,
      `--authorized-keys=${keys}`,
      "--require-authorized-keys",
    );
    expect(printed).toHaveLength(1);
    expect(printed[0]).toMatch(/\(required\)\]$/);
    await expect(ssh(sshPort, { password: "any" })).rejects.toThrow(); // pragma: allowlist secret
    await expect(ssh(sshPort, { privateKey: generateHostKey("other") })).rejects.toThrow();
    expect(calls).toEqual([]);
    await ssh(sshPort, { privateKey: alice });
    await vi.waitFor(() => expect(calls).toHaveLength(1));
  });

  it("says nothing of keys that there are none of", async () => {
    const { url } = await terminal();
    const sshPort = await freePort();
    const { printed } = await listen(url, "--port=0", `--ssh-port=${sshPort}`);
    expect(printed[0]).toMatch(/\/term$/);
  });

  it("opens itself to the network only when told to", async () => {
    const { url } = await terminal();
    const [port, sshPort] = [await freePort(), await freePort()];
    for (const [ports, ...more] of [
      [`--port=${port}`],
      ["--port=0", `--ssh-port=${sshPort}`],
      // Not one of the two without the other.
      [`--port=${port}`, `--ssh-port=${sshPort}`, "--allow-unauthenticated-telnet"],
    ] as [string, ...string[]][]) {
      const command = startCommand(["listen", url, ports, ...more]);
      expect(await command.code).toBe(1);
      expect(command.printed).toEqual([]);
      expect(command.said.join()).toMatch(/^uterm-ts listen: refusing to start an/);
      await expect(telnet(port)).rejects.toThrow();
    }
    const open = startCommand([
      "listen",
      url,
      `--port=${port}`,
      `--ssh-port=${sshPort}`,
      "--allow-unauthenticated-telnet",
      "--allow-unauthenticated-ssh",
    ]);
    await open.up;
    expect(open.printed).toHaveLength(2);
    expect(open.printed[0]).toContain(`telnet://0.0.0.0:${port}`);
  });

  it("takes no host key that others can read, or that is not there", async () => {
    const { url } = await terminal();
    const sshPort = await freePort();
    for (const [key, why] of [
      [fileOf(generateHostKey("host"), 0o644), "insecure mode 0o644"],
      ["/nowhere/key", "ENOENT"],
    ] as const) {
      const command = startCommand([
        "listen",
        url,
        "--port=0",
        `--ssh-port=${sshPort}`,
        `--server-key=${key}`,
        "--bind=::1",
      ]);
      expect(await command.code).toBe(1);
      expect(command.said.join()).toContain(why);
    }
  });

  it.each([
    [[], "one WS_URL is needed"],
    [["ws://h/", "ws://i/"], "one WS_URL is needed"],
    [["http://user:hunter2@h/"], "WS_URL must be a ws:// or wss:// URL without a fragment"], // pragma: allowlist secret
    [["ws://h/#there"], "WS_URL must be a ws:// or wss:// URL without a fragment"],
    [["nothing"], "WS_URL must be a ws:// or wss:// URL without a fragment"],
    [["ws://h/", "--port=0"], "at least one of --port and --ssh-port must not be 0"],
    [["ws://h/", "--port=x"], '--port must be a number from 0 to 65535, got "x"'],
    [["ws://h/", "--ssh-port=65536"], '--ssh-port must be a number from 0 to 65535, got "65536"'],
    [["ws://h/", "--color-mode=8"], '--color-mode must be passthrough, 256, 16, got "8"'],
    [["ws://h/", "--text-encoding=ebcdic"], '--text-encoding must be latin-1, cp437 or utf-8, got "ebcdic"'],
    [["ws://h/", "--require-authorized-keys"], "--require-authorized-keys needs --authorized-keys"],
  ] as [string[], string][])("cannot be called with %j", async (argv, why) => {
    const command = startCommand(["listen", ...argv]);
    expect(await command.code).toBe(2);
    expect(command.said).toEqual([why, LISTEN_USAGE]);
  });
});
