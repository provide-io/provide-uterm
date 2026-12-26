//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The session of one client of a gateway, on a WebSocket server that does what the test says. */

import { once } from "node:events";
import type { IncomingMessage } from "node:http";
import { createServer as createTlsServer } from "node:https";
import { type AddressInfo, createServer, type Socket } from "node:net";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { type WebSocket, WebSocketServer } from "ws";
import { ControlFrameDecoder, encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import { certificateAddress, selfSigned } from "../testing/tls-cert.ts";
import { type GatewayClient, runGatewaySession, type SessionOptions } from "./index.ts";

/** One WebSocket of a session, as its server sees it. */
interface Call {
  ws: WebSocket;
  url: string;
  frames: Record<string, unknown>[];
  typed(): string;
  closed: Promise<number>;
}

/** A terminal server: `onCall` is what it does with each WebSocket. */
async function upstream(onCall: (call: Call, number: number) => void = () => undefined) {
  const calls: Call[] = [];
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 });
  server.on("connection", (ws, request: IncomingMessage) => {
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
    const closed = new Promise<number>((resolve) => {
      ws.once("close", resolve);
    });
    const call = { ws, url: String(request.url), frames, typed: () => typed, closed };
    calls.push(call);
    onCall(call, calls.length);
  });
  await once(server, "listening");
  const { port } = server.address() as AddressInfo;
  const stop = async () => {
    for (const { ws } of calls) {
      ws.terminate();
    }
    await new Promise((resolve) => server.close(resolve));
  };
  onTestFinished(stop);
  return { calls, port, stop, url: `ws://127.0.0.1:${port}/term` };
}

/** Somebody at a terminal. */
function client(write?: GatewayClient["write"]) {
  const keys: (Uint8Array | undefined)[] = [];
  let shown = "";
  let wake: () => void = () => undefined;
  const push = (data: Uint8Array | undefined) => {
    keys.push(data);
    wake();
  };
  const read = async () => {
    while (keys.length === 0) {
      await new Promise<void>((resolve) => {
        wake = resolve;
      });
    }
    return keys.shift();
  };
  return {
    read,
    write:
      write ??
      (async (data: Uint8Array) => {
        shown += Buffer.from(data).toString("latin1");
      }),
    type: (text: string) => push(Buffer.from(text, "latin1")),
    leave: () => push(undefined),
    shown: () => shown,
  };
}

/** Have the session of `who`, without long waits, and end it with the test. */
function session(who: ReturnType<typeof client>, url: string, options: SessionOptions = {}) {
  const over = runGatewaySession(who, url, {
    ...options,
    limits: { reconnectDelayMs: 20, closeTimeoutMs: 300, ...options.limits },
  });
  onTestFinished(async () => {
    who.leave();
    await over;
  });
  return over;
}

const RECONNECTING = "\x1b7\x1b[999;1H\x1b[2;36m* reconnecting...\x1b[0m\x1b8";

describe("the session of a gateway's client", () => {
  it("goes both ways until the client leaves", async () => {
    const server = await upstream();
    const who = client();
    const over = session(who, server.url);
    who.type("l\xe9\x10");
    who.type("s\r");
    await vi.waitFor(() => expect(server.calls[0]?.typed()).toBe("l\xe9\x10s\r"));
    const [call] = server.calls as [Call];
    expect(call.url).toBe("/term");
    expect(call.frames).toEqual([{ type: "hello", v: 1, features: ["supports_redirect"] }]);
    call.ws.send(encodeTerminalData("\xe9one\n"));
    call.ws.send(Buffer.from([0xff, 0x0a]));
    await vi.waitFor(() => expect(who.shown()).toBe("\xe9one\n\xff\n"));
    who.leave();
    await over;
    expect(await call.closed).toBe(1000);
  });

  it("shows what the client can show", async () => {
    const server = await upstream();
    const who = client();
    void session(who, server.url, { colorMode: "16", textEncoding: "cp437" });
    await vi.waitFor(() => expect(server.calls).toHaveLength(1));
    server.calls[0]?.ws.send(encodeTerminalData("\x1b[38;2;255;0;0m\u2500"));
    await vi.waitFor(() => expect(who.shown()).toBe("\x1b[31m\xc4"));
  });

  it("is over when the server says so", async () => {
    const server = await upstream(({ ws }) => {
      ws.send(encodeTerminalData("bye"));
      ws.close(1000);
    });
    const who = client();
    await session(who, server.url);
    expect(who.shown()).toBe("bye");
    expect(server.calls).toHaveLength(1);
  });

  it("goes on when the WebSocket drops, with nothing that was typed lost", async () => {
    const server = await upstream(({ ws }, number) => {
      ws.send(encodeControlFrame({ type: "session_token", token: `t${number}`, player_id: 7 }));
      if (number > 1) {
        ws.send(encodeControlFrame({ type: "resume_ok" }));
      }
    });
    const who = client();
    const identity = { type: "identity", subject: "user:a" };
    void session(who, server.url, { identity });
    await vi.waitFor(() => expect(server.calls[0]?.frames).toHaveLength(2));
    // It has the token once what came after it is shown.
    server.calls[0]?.ws.send(encodeTerminalData("on"));
    await vi.waitFor(() => expect(who.shown()).toBe("on"));
    server.calls[0]?.ws.terminate();
    await vi.waitFor(() => expect(who.shown()).toContain(`on${RECONNECTING}`));
    who.type("early");
    await vi.waitFor(() => expect(server.calls[1]?.typed()).toBe("early"));
    expect(server.calls[1]?.frames).toEqual([
      identity,
      { type: "resume", token: "t1", player_id: 7 },
      { type: "hello", v: 1, features: ["supports_redirect"] },
    ]);
    await vi.waitFor(() => expect(who.shown()).toBe(`on${RECONNECTING}\r\n[Session resumed]\r\n`));
  });

  it("begins anew when the server does not know its token any more", async () => {
    const server = await upstream(({ ws }, number) => {
      ws.send(encodeControlFrame(number === 1 ? { type: "session_token", token: "t" } : { type: "resume_failed" }));
      // Once it has heard what the gateway begins with.
      ws.on("message", (data: Buffer) => data.includes("hello") && ws.close(1012));
    });
    void session(client(), server.url);
    await vi.waitFor(() => expect(server.calls.length).toBeGreaterThan(2));
    const resumed = server.calls.slice(0, 3).map(({ frames }) => frames.some(({ type }) => type === "resume"));
    expect(resumed).toEqual([false, true, false]);
  });

  it("skips what nobody can read", async () => {
    const server = await upstream(({ ws }) => {
      ws.send("\x10\x02this is no frame");
      ws.send(encodeTerminalData("fine"));
    });
    const who = client();
    void session(who, server.url);
    await vi.waitFor(() => expect(who.shown()).toBe("fine"));
  });

  it("is given up when the server stays away", async () => {
    const { url, stop } = await upstream();
    await stop();
    const who = client();
    await session(who, url, { limits: { maxReconnects: 2 } });
    expect(who.shown()).toBe(RECONNECTING.repeat(2));
  });

  it("is over when the client leaves while there is no WebSocket", async () => {
    const { url, stop } = await upstream();
    await stop();
    const who = client();
    const over = session(who, url, { limits: { reconnectDelayMs: 60_000 } });
    await vi.waitFor(() => expect(who.shown()).toBe(RECONNECTING));
    who.leave();
    await over;
  });

  it("is over when the client cannot be told that the WebSocket has gone", async () => {
    const { url, stop } = await upstream();
    await stop();
    const who = client(() => Promise.reject(new Error("gone")));
    await session(who, url, { limits: { reconnectDelayMs: 60_000 } });
  });

  it("does not wait for a server that never answers once the client has left", async () => {
    const calls: Socket[] = [];
    const silent = createServer((socket) => calls.push(socket.on("error", () => undefined)));
    silent.listen(0, "127.0.0.1");
    await once(silent, "listening");
    onTestFinished(() => void silent.close());
    const who = client();
    const over = session(who, `ws://127.0.0.1:${(silent.address() as AddressInfo).port}/`);
    await vi.waitFor(() => expect(calls).toHaveLength(1));
    who.leave();
    await over;
    await vi.waitFor(() =>
      expect(calls[0]?.destroyed || calls[0]?.readableEnded || calls[0]?.resume().destroyed).toBe(true),
    );
  });

  it("follows a redirect at once, and only on the same host", async () => {
    const server = await upstream(({ ws, url }) => {
      if (url === "/term") {
        ws.send(encodeControlFrame({ type: "redirect", path: "/two?a=1" }));
      }
    });
    const who = client();
    void session(who, server.url, { limits: { reconnectDelayMs: 60_000 } });
    await vi.waitFor(() => expect(server.calls.map(({ url }) => url)).toEqual(["/term", "/two?a=1"]));
    expect(await server.calls[0]?.closed).toBe(1000);
    who.type("x");
    await vi.waitFor(() => expect(server.calls[1]?.typed()).toBe("x"));
    server.calls[1]?.ws.send(encodeControlFrame({ type: "redirect", path: "//evil/" }));
    await vi.waitFor(async () => expect(await server.calls[1]?.closed).toBe(1000));
    expect(server.calls).toHaveLength(2);
    expect(who.shown()).toBe("");
  });

  it("does not follow redirects for ever", async () => {
    const server = await upstream(({ ws }) => ws.send(encodeControlFrame({ type: "redirect", path: "/term" })));
    await session(client(), server.url, { limits: { maxRedirects: 3 } });
    expect(server.calls).toHaveLength(4);
  });

  it("is over when nobody says anything for too long, and not before", async () => {
    const server = await upstream();
    const who = client();
    let ended = false;
    const over = session(who, server.url, { limits: { idleTimeoutMs: 400 } }).then(() => {
      ended = true;
    });
    for (let said = 0; said < 6; said += 1) {
      await new Promise((resolve) => setTimeout(resolve, 100));
      who.type(".");
    }
    expect(ended).toBe(false);
    await over;
    expect(server.calls).toHaveLength(1);
  });

  it("is over when the client takes nothing", async () => {
    const server = await upstream(({ ws }) => ws.send(encodeTerminalData("hello")));
    await session(
      client(() => new Promise(() => undefined)),
      server.url,
      { limits: { writeTimeoutMs: 50 } },
    );
    expect(await server.calls[0]?.closed).toBe(1000);
  });

  it("has the server wait for a client that is slow", async () => {
    let release: () => void = () => undefined;
    const slow = new Promise<void>((resolve) => {
      release = resolve;
    });
    let taken = 0;
    const server = await upstream();
    const who = client(async (data) => {
      await slow;
      taken += data.length;
    });
    void session(who, server.url);
    await vi.waitFor(() => expect(server.calls).toHaveLength(1));
    const [call] = server.calls as [Call];
    for (let sent = 0; sent < 40; sent += 1) {
      call.ws.send(encodeTerminalData("x".repeat(500_000)));
    }
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(call.ws.bufferedAmount).toBeGreaterThan(0);
    release();
    await vi.waitFor(() => expect(taken).toBe(20_000_000), 4000);
  });

  it("goes on elsewhere when the server takes nothing", async () => {
    const server = await upstream(({ ws }, number) => {
      if (number === 1) {
        ws.pause();
      }
    });
    const who = client();
    void session(who, server.url, { limits: { writeTimeoutMs: 200 } });
    await vi.waitFor(() => expect(server.calls).toHaveLength(1));
    who.type("x".repeat(30_000_000));
    await vi.waitFor(() => expect(server.calls).toHaveLength(2), 4000);
  });

  it("cuts a server off that does not say goodbye", async () => {
    const server = await upstream(({ ws }) => ws.pause());
    const who = client();
    const over = session(who, server.url, { limits: { closeTimeoutMs: 100 } });
    await vi.waitFor(() => expect(server.calls).toHaveLength(1));
    who.leave();
    await over;
    server.calls[0]?.ws.resume();
    await server.calls[0]?.closed;
  });

  it("tells a server nothing whose certificate is nobody's", async () => {
    // Whatever the environment allows.
    vi.stubEnv("NODE_TLS_REJECT_UNAUTHORIZED", "0");
    onTestFinished(() => void vi.unstubAllEnvs());
    const { key, cert } = selfSigned(certificateAddress(Buffer.from([127, 0, 0, 1])));
    let asked = 0;
    const server = createTlsServer({ key, cert }, () => {
      asked += 1;
    });
    server.on("upgrade", () => {
      asked += 1;
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    onTestFinished(() => void server.close());
    const { port } = server.address() as AddressInfo;
    await session(client(), `wss://127.0.0.1:${port}/`, { limits: { maxReconnects: 0 } });
    expect(asked).toBe(0);
  });
});
