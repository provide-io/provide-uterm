//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** WebSockets on Node, over real ones. */

import { once } from "node:events";
import { connect } from "node:net";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import type { ServerApp } from "./app.ts";
import { type RunningServer, serveApp } from "./node-http.ts";
import { MAX_UNSENT_BYTES, NodeSocket, PING_INTERVAL_MS } from "./node-socket.ts";
import { MAX_WS_MESSAGE_BYTES, type SocketConnection, type SocketHandler } from "./ws/connection.ts";

const cleanups: (() => Promise<void> | void)[] = [];

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) {
    await cleanup();
  }
  vi.restoreAllMocks();
});

/** A server whose every WebSocket is `handler`'s. */
async function serve(handler: SocketHandler, upgrade?: ServerApp["upgrade"]): Promise<RunningServer> {
  const app: ServerApp = {
    ready: true,
    routes: [],
    handle: async () => new Response("plain"),
    upgrade: upgrade ?? (async () => handler),
    start: async () => async () => undefined,
  };
  const server = await serveApp(app);
  cleanups.push(() => server.close());
  return server;
}

async function dial(server: RunningServer): Promise<WebSocket> {
  const socket = new WebSocket(server.baseUrl.replace("http", "ws"));
  socket.on("error", () => undefined);
  cleanups.push(() => socket.terminate());
  await once(socket, "open");
  return socket;
}

async function closed(socket: WebSocket): Promise<[number, string]> {
  const [code, reason] = (await once(socket, "close")) as [number, Buffer];
  return [code, reason.toString()];
}

/** A connection the test itself holds, and its peer. */
async function pair(): Promise<{ connection: SocketConnection; peer: WebSocket; finish: () => void }> {
  let finish = () => {};
  let take: (connection: SocketConnection) => void = () => undefined;
  const taken = new Promise<SocketConnection>((resolve) => {
    take = resolve;
  });
  const server = await serve(async (connection) => {
    take(connection);
    await new Promise<void>((resolve) => {
      finish = resolve;
      cleanups.push(resolve);
    });
  });
  const peer = await dial(server);
  return { connection: await taken, peer, finish: () => finish() };
}

describe("a conversation", () => {
  it("goes both ways, text and bytes, and is closed when it is over", async () => {
    const server = await serve(async (connection) => {
      for (let said = await connection.receive(60); said !== "bye"; said = await connection.receive(60)) {
        await connection.sendText(`heard ${said}`);
      }
    });
    const peer = await dial(server);
    const heard: string[] = [];
    peer.on("message", (data) => void heard.push(String(data)));
    const over = closed(peer);
    peer.send("héllo");
    peer.send(Buffer.from([0xe9, 0x1b]));
    peer.send("bye");
    expect(await over).toEqual([1000, ""]);
    expect(heard).toEqual(["heard héllo", "heard é\x1b"]);
  });

  it("carries bytes as they are, until it is over", async () => {
    const { connection, peer } = await pair();
    const heard = once(peer, "message");
    await connection.sendBytes(Uint8Array.of(0, 128, 255));
    expect(await heard).toEqual([Buffer.of(0, 128, 255), true]);
    peer.close();
    expect(await connection.receive(5)).toBeUndefined();
    await expect(connection.sendBytes(Uint8Array.of(1))).rejects.toThrow("connection closed");
  });

  it("says when text is on its way, which is not before the peer reads", async () => {
    const { connection, peer } = await pair();
    let heard = 0;
    peer.on("message", (data: Buffer) => {
      heard += data.length;
    });
    await connection.deliver("one");
    peer.pause();
    // More than any buffer between the two holds.
    const large = 32 * 1024 * 1024;
    let isSent = false;
    const sending = connection.deliver("x".repeat(large)).then(() => {
      isSent = true;
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(isSent).toBe(false);
    peer.resume();
    await sending;
    await vi.waitFor(() => expect(heard).toBe(3 + large));
    peer.close();
    await connection.receive(5);
    await expect(connection.deliver("x")).rejects.toThrow("connection closed");
  });

  it("says when bytes did not get out", async () => {
    const { connection } = await pair();
    const send = vi
      .spyOn(WebSocket.prototype, "send")
      .mockImplementation(((_data: unknown, done: (e: Error) => void) => done(new Error("write EPIPE"))) as never);
    await expect(connection.sendBytes(Uint8Array.of(1))).rejects.toThrow("write EPIPE");
    send.mockRestore();
  });

  it("ends for its handler when the peer leaves, after what it still said", async () => {
    const { connection, peer } = await pair();
    peer.send("last");
    peer.close();
    await once(peer, "close");
    expect(await connection.receive(60)).toBe("last");
    expect(await connection.receive(60)).toBeUndefined();
    await expect(connection.sendText("x")).rejects.toThrow("connection closed");
  });

  it("ends for its handler when nothing is said for too long, or it was closed here", async () => {
    const { connection, peer } = await pair();
    expect(await connection.receive(0.01)).toBeUndefined();
    const over = closed(peer);
    const waiting = connection.receive(60);
    connection.close(1008, "é".repeat(100));
    expect(await waiting).toBeUndefined();
    expect(await over).toEqual([1008, "é".repeat(61)]);
  });

  it("is not read on while its handler is behind", async () => {
    const { connection, peer } = await pair();
    const pause = vi.spyOn(WebSocket.prototype, "pause");
    const resume = vi.spyOn(WebSocket.prototype, "resume");
    const large = "x".repeat(MAX_WS_MESSAGE_BYTES);
    peer.send(large);
    peer.send("more");
    await expect.poll(() => pause.mock.calls.length).toBeGreaterThan(0);
    resume.mockClear();
    const said = [await connection.receive(60), await connection.receive(60)];
    expect(said).toEqual([large, "more"]);
    expect(resume).toHaveBeenCalled();
  });

  it("hears the goodbye of a peer that was still talking when it was closed here", async () => {
    const { connection, peer } = await pair();
    for (let sent = 0; sent < 16; sent += 1) {
      peer.send("x".repeat(1_000_000));
    }
    const over = closed(peer);
    const began = performance.now();
    connection.close(1000, "enough");
    expect(await over).toEqual([1000, "enough"]);
    // Sooner than a peer is cut off that does not answer.
    expect(performance.now() - began).toBeLessThan(4000);
  });

  it("is told that its peer has left while it waits for something else", async () => {
    let left!: () => void;
    const noticed = new Promise<void>((resolve) => {
      left = resolve;
    });
    const server = await serve(async (_connection, gone) => {
      await once(gone, "abort");
      left();
    });
    (await dial(server)).terminate();
    await noticed;
  });

  it("is ended by a message that is too long", async () => {
    const { connection, peer } = await pair();
    const over = closed(peer);
    peer.send("x".repeat(MAX_WS_MESSAGE_BYTES + 1));
    expect((await over)[0]).toBe(1009);
    expect(await connection.receive(60)).toBeUndefined();
  });

  it("is given up when the peer has stopped reading", async () => {
    const { connection, peer } = await pair();
    vi.spyOn(WebSocket.prototype, "bufferedAmount", "get").mockReturnValue(MAX_UNSENT_BYTES + 1);
    const over = closed(peer);
    await expect(connection.sendText("x")).rejects.toThrow("its peer has stopped reading");
    expect((await over)[0]).toBe(1006);
  });

  it("is ended by a handler that failed, and nothing else is", async () => {
    let fail = true;
    const server = await serve(async (connection) => {
      if (fail) {
        fail = false;
        throw new Error("fault");
      }
      await connection.receive(60);
    });
    const first = await dial(server);
    expect(await closed(first)).toEqual([1011, "internal error"]);
    const second = await dial(server);
    expect(second.readyState).toBe(WebSocket.OPEN);
  });
});

describe("a peer that says nothing", () => {
  /** A socket of `ws` as far as {@link NodeSocket} uses one. */
  function silent() {
    const listeners = new Map<string, () => void>();
    return {
      isPaused: false,
      on: (name: string, listener: () => void) => void listeners.set(name, listener),
      ping: vi.fn((sent: () => void) => sent()),
      pause: vi.fn(),
      resume: vi.fn(),
      terminate: vi.fn(),
      close: vi.fn(),
      tell: (name: string) => listeners.get(name)?.(),
    };
  }

  afterEach(() => {
    vi.useRealTimers();
  });

  it("is asked, and given up when it does not answer", () => {
    vi.useFakeTimers();
    const ws = silent();
    new NodeSocket(ws as unknown as WebSocket);
    vi.advanceTimersByTime(PING_INTERVAL_MS);
    ws.tell("pong");
    vi.advanceTimersByTime(PING_INTERVAL_MS);
    expect(ws.ping).toHaveBeenCalledTimes(2);
    expect(ws.terminate).not.toHaveBeenCalled();
    ws.isPaused = true;
    vi.advanceTimersByTime(PING_INTERVAL_MS);
    expect(ws.terminate).not.toHaveBeenCalled();
    ws.isPaused = false;
    vi.advanceTimersByTime(PING_INTERVAL_MS);
    expect(ws.terminate).toHaveBeenCalledTimes(1);
    ws.tell("error");
    ws.tell("close");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("is not waited for when it does not answer a close", () => {
    vi.useFakeTimers();
    const ws = silent();
    new NodeSocket(ws as unknown as WebSocket).close(1000);
    vi.advanceTimersByTime(5000);
    expect(ws.terminate).toHaveBeenCalledTimes(1);
  });
});

describe("stopping", () => {
  it("tells every peer to come back, and waits until its handler is done", async () => {
    let done = false;
    const server = await serve(async (connection) => {
      await connection.receive(60);
      await new Promise((resolve) => setTimeout(resolve, 20));
      done = true;
    });
    const over = closed(await dial(server));
    await server.close();
    expect(await over).toEqual([1012, "server shutting down"]);
    expect(done).toBe(true);
  });

  it("lets nobody in who was still being asked about", async () => {
    let asked: () => void = () => undefined;
    let admit: (handler: SocketHandler) => void = () => undefined;
    const arrived = new Promise<void>((resolve) => {
      asked = resolve;
    });
    const handler = vi.fn(async () => {});
    const server = await serve(handler, () => {
      asked();
      return new Promise((resolve) => {
        admit = resolve;
      });
    });
    const socket = new WebSocket(server.baseUrl.replace("http", "ws"));
    const over = closed(socket);
    await arrived;
    const stopped = server.close();
    admit(handler);
    expect((await over)[0]).toBe(1012);
    await stopped;
    expect(handler).not.toHaveBeenCalled();
  });
});

describe("an upgrade over the wire", () => {
  /** Send `lines` as they are, and read until the server hangs up. */
  async function raw(server: RunningServer, ...lines: string[]): Promise<string> {
    const socket = connect(server.port, server.host);
    socket.write(`${lines.join("\r\n")}\r\n\r\n`);
    let answer = "";
    for await (const chunk of socket) {
      answer += String(chunk);
    }
    return answer;
  }

  const upgrade = ["Host: x", "Connection: Upgrade", "Upgrade: websocket"];

  it("is refused with the answer the application gives", async () => {
    const server = await serve(
      async () => {},
      async () => Response.json({ detail: "no" }, { status: 401, headers: { "WWW-Authenticate": "Bearer" } }),
    );
    const answer = await raw(server, "GET /ws HTTP/1.1", ...upgrade);
    expect(answer).toMatch(/^HTTP\/1\.1 401 Unauthorized\r\n/);
    expect(answer).toMatch(/www-authenticate: Bearer\r\n/);
    expect(answer.split("\r\n\r\n")[1]).toBe('{"detail":"no"}');
  });

  it("is refused when deciding about it fails", async () => {
    const server = await serve(
      async () => {},
      async () => {
        throw new Error("fault");
      },
    );
    expect(await raw(server, "GET /ws HTTP/1.1", ...upgrade)).toMatch(/^HTTP\/1\.1 500 /);
  });

  it("is refused when it is no handshake, once the caller is known", async () => {
    const server = await serve(async () => {});
    expect(await raw(server, "GET /ws HTTP/1.1", ...upgrade)).toMatch(/^HTTP\/1\.1 400 /);
  });

  it("to anything else is answered in plain", async () => {
    const server = await serve(async () => {});
    const lines = ["GET / HTTP/1.1", "Host: x", "Connection: Upgrade, close", "Upgrade: h2c"];
    expect(await raw(server, ...lines)).toMatch(/^HTTP\/1\.1 200 /);
  });

  it("may be given up before it is answered", async () => {
    let gone: () => void = () => undefined;
    const left = new Promise<void>((resolve) => {
      gone = resolve;
    });
    const server = await serve(
      async () => {},
      async () => {
        await left;
        return Response.json({}, { status: 401 });
      },
    );
    const socket = connect(server.port, server.host);
    socket.write(`GET /ws HTTP/1.1\r\n${upgrade.join("\r\n")}\r\n\r\n`);
    await new Promise((resolve) => setTimeout(resolve, 20));
    socket.resetAndDestroy();
    await new Promise((resolve) => setTimeout(resolve, 20));
    gone();
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(await (await fetch(server.baseUrl)).text()).toBe("plain");
  });
});
