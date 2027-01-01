//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { once } from "node:events";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import type { Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { WebSocketServer } from "ws";
import { ControlFrameDecoder, encodeControlFrame } from "../control-channel/index.ts";
import { attachWorker, startWorker, validateWorker } from "./index.ts";

const active = { id: "demo_1", argv: ["/bin/cat"] };
async function readTo(socket: Socket, word: string): Promise<string> {
  let text = "";
  for await (const raw of socket.iterator({ destroyOnReturn: false })) {
    text += raw.toString();
    if (text.includes(word)) return text;
  }
  throw new Error("worker closed before output arrived");
}

describe.skipIf(process.platform === "win32")("native worker", () => {
  const path = (cleanup: (action: () => void) => void) => {
    const root = mkdtempSync(join(tmpdir(), "ut-"));
    cleanup(() => rmSync(root, { recursive: true, force: true }));
    return join(root, "s");
  };

  it("survives detachment, replays the emulated UTF-8 screen and reaps its PTY", async ({ onTestFinished }) => {
    const socketPath = path(onTestFinished);
    const worker = await startWorker({
      ...active,
      socketPath,
      argv: [
        "/bin/sh",
        "-c",
        'printf "ready"; read answer; printf "\\033[2J\\033[H%s" "$1"; read end; echo goodbye',
        "sh",
        "λ🙂 $HOME",
      ],
    });
    try {
      expect(lstatSync(socketPath).mode & 0o777).toBe(0o600);
      const first = await attachWorker(socketPath);
      expect(await readTo(first, "ready")).toContain("\x1b[2J");
      const extra = await attachWorker(socketPath);
      extra.resume();
      await once(extra, "close");
      expect(extra.bytesRead).toBe(0);
      first.write("next\r");
      await readTo(first, "$HOME");
      first.end();
      first.resume();
      await once(first, "close");
      const second = await attachWorker(socketPath);
      const repaint = await readTo(second, "$HOME");
      expect(repaint).toContain("λ🙂 $HOME");
      expect(repaint).not.toContain("ready");
      expect(repaint).toContain("\r\n");
      second.write("done\r");
      await readTo(second, "goodbye");
      await worker.done;
      expect(existsSync(socketPath)).toBe(false);
    } finally {
      await worker.close();
    }
  });

  it("requires a private socket and refuses a file, symlink, wrong mode or loose directory", async ({
    onTestFinished,
  }) => {
    const socketPath = path(onTestFinished);
    writeFileSync(socketPath, "keep");
    await expect(startWorker({ ...active, socketPath })).rejects.toThrow(/exist/);
    await expect(attachWorker(socketPath)).rejects.toThrow(/socket/);
    expect(readFileSync(socketPath, "utf8")).toBe("keep");
    const alias = `${socketPath}link`;
    symlinkSync(join(socketPath, ".."), alias);
    await expect(attachWorker(join(alias, "s"))).rejects.toThrow(/directory/);
    const cancel = new AbortController();
    const worker = await startWorker({ ...active, socketPath: `${socketPath}2`, signal: cancel.signal });
    try {
      chmodSync(`${socketPath}2`, 0o660);
      await expect(attachWorker(`${socketPath}2`)).rejects.toThrow(/socket/);
      chmodSync(join(socketPath, ".."), 0o750);
      await expect(attachWorker(`${socketPath}2`)).rejects.toThrow(/directory/);
    } finally {
      cancel.abort();
      await worker.done;
    }
  });

  it("bounds the argument count and UTF-8 bytes before spawning", () => {
    const check = (argv: string[]) => validateWorker({ ...active, socketPath: "/unused", argv });
    const prefix = "é".repeat(65535);
    expect(() => check(Array(4096).fill("x"))).not.toThrow();
    expect(() => check(Array(4097).fill("x"))).toThrow(RangeError);
    expect(() => check(["cmd", `${prefix}a`])).not.toThrow();
    expect(() => check(["cmd", `${prefix}é`])).toThrow(RangeError);
  });

  it.each([
    { id: "../a" },
    { id: "bad\n" },
    { id: "a".repeat(65) },
    { argv: [] },
    { argv: [""] },
    { socketPath: "relative" },
    { socketPath: `/${"é".repeat(50)}` },
    { server: 1 as unknown as string },
    { server: "file:///srv" },
    { server: "http:///missing-host" },
    { server: "ws://host:0" },
    { server: "http://@host" },
    { server: "ws://host#fragment" },
    { server: "http://host", token: "space here" },
    { server: "http://host", token: "a".repeat(8193) },
    { server: "http://host", token: "ü" },
    { server: "https://example.com?q=1" },
    { token: "test" },
  ])("rejects malformed options %j", async (options) => {
    await expect(startWorker({ ...active, socketPath: "/unused", ...options })).rejects.toThrow(RangeError);
  });

  it("uses the worker route, requires takeover, forwards data and answers a snapshot from the live PTY", async ({
    onTestFinished,
  }) => {
    const socketPath = path(onTestFinished);
    const hub = new WebSocketServer({ host: "127.0.0.1", port: 0 });
    await once(hub, "listening");
    const { port } = hub.address() as { port: number };
    const connected = once(hub, "connection");
    const worker = await startWorker({
      ...active,
      socketPath,
      server: `http://127.0.0.1:${port}`,
      token: "local-test",
      remoteOutput: (text) => text.replaceAll("from-hub", "masked"),
    });
    try {
      const [ws, request] = await connected;
      expect(request.url).toBe("/ws/worker/demo_1/term");
      expect(request.headers.authorization).toBe("Bearer local-test");
      const decoder = new ControlFrameDecoder();
      const frames: Record<string, unknown>[] = [];
      let output = "";
      ws.on("message", (data: Buffer) => {
        for (const chunk of decoder.feed(data.toString())) {
          if (chunk.kind === "data") output += chunk.data;
          else frames.push(chunk.control);
        }
      });
      await expect.poll(() => frames[0]).toMatchObject({ type: "worker_hello", input_mode: "hijack" });
      ws.send(encodeControlFrame({ type: "control", action: "pause" }));
      ws.send("from-hub\r");
      await expect.poll(() => output).toContain("masked");
      expect(output).not.toContain("from-hub");
      ws.send(encodeControlFrame({ type: "resize", cols: 102, rows: 28 }));
      ws.send(encodeControlFrame({ type: "control", action: "step" }));
      ws.send(encodeControlFrame({ type: "snapshot_req", req_id: "live" }));
      await expect
        .poll(() => frames.find((f) => f.req_id === "live"))
        .toMatchObject({ type: "snapshot", cols: 102, rows: 28, screen: expect.stringContaining("masked") });
      ws.close(4409);
      await once(ws, "close");
      const local = await attachWorker(socketPath);
      await readTo(local, "from-hub");
      local.write("still-here\r");
      await readTo(local, "still-here");
      local.destroy();
    } finally {
      await worker.close();
      hub.close();
    }
  });
});

it.skipIf(process.platform === "win32")(
  "lets the host inspect, send, and resize while a local viewer is attached",
  async ({ onTestFinished }) => {
    const root = mkdtempSync(join(tmpdir(), "h-"));
    onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    const socketPath = join(root, "s");
    const worker = await startWorker({
      ...active,
      socketPath,
      argv: ["/bin/sh", "-c", 'printf "ready-%s-%s" "$VALUE" "$PWD"; read word; printf "got-%s" "$word"; read next'],
      cols: 93,
      rows: 30,
      cwd: root,
      env: { VALUE: "host" },
    });
    try {
      expect(worker.attached).toBe(false);
      expect(() => worker.send(Buffer.alloc((1 << 20) + 1))).toThrow(/large/);
      await expect.poll(() => worker.snapshot().screen).toContain("ready-host-");
      expect(worker.snapshot()).toMatchObject({ cols: 93, rows: 30 });
      const socket = await attachWorker(socketPath);
      await readTo(socket, "ready-host-");
      expect(worker.attached).toBe(true);
      worker.resize(120, 40);
      worker.send("input\r");
      await readTo(socket, "got-input");
      expect(worker.snapshot()).toMatchObject({ cols: 120, rows: 40 });
      socket.write(Buffer.from([29, 82, 0, 90, 0, 28]));
      await expect.poll(() => worker.snapshot().cols).toBe(90);
      socket.write(Buffer.from([29, 0]));
      socket.resume();
      await once(socket, "close");
      await expect.poll(() => worker.attached).toBe(false);
      worker.send(Buffer.from("done\r"));
      await worker.done;
      expect(() => worker.send("after")).toThrow(/closed/);
      expect(() => worker.resize(40, 30)).toThrow(/closed/);
    } finally {
      await worker.shutdown();
    }
  },
);
