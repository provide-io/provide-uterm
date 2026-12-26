//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The Node binding, exercised over a real socket.
 *
 * There is no useful way to fake this one: what it is for is the translation
 * between Node's streams and the `Request`/`Response` pair the application
 * speaks, and a mock of Node's `http` would be a test of the mock. So every
 * case below binds an ephemeral port and talks to it.
 */

import { once } from "node:events";
import type { IncomingMessage } from "node:http";
import { connect } from "node:net";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import type { ServerApp } from "./app.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { LINGER_MS, MAX_BODY_BYTES, type RunningServer, serveApp, toRequest } from "./node-http.ts";
import { CLOSE_TIMEOUT_MS } from "./node-socket.ts";

/** Run something against a server, and always take the server down after. */
async function withServer(app: ServerApp, body: (server: RunningServer) => Promise<void>): Promise<void> {
  const server = await serveApp(app);
  try {
    await body(server);
  } finally {
    await server.close();
  }
}

/** What an application has besides answering requests. */
const IDLE: Omit<ServerApp, "handle"> = {
  ready: true,
  routes: [],
  upgrade: async () => Response.json({ detail: "Not Found" }, { status: 404 }),
  start: async () => async () => undefined,
};

/** An application that answers with whatever it was asked. */
function echo(): ServerApp {
  return {
    ...IDLE,
    handle: async (request) => {
      return Response.json({
        method: request.method,
        path: new URL(request.url).pathname,
        authorization: request.headers.get("authorization"),
        cookies: request.headers.getSetCookie === undefined ? [] : [],
        body: request.method === "GET" ? null : await request.text(),
      });
    },
  };
}

describe("serving over a socket", () => {
  it("reads a body only as far as it may go", async () => {
    await withServer(echo(), async (server) => {
      const whole = await fetch(server.baseUrl, { method: "POST", body: "x".repeat(MAX_BODY_BYTES) });
      expect(whole.status).toBe(200);
      const longer = await fetch(server.baseUrl, { method: "POST", body: "x".repeat(MAX_BODY_BYTES + 1) });
      expect([longer.status, await longer.json()]).toEqual([413, { detail: "request body too large" }]);
    });
  });

  it("may be sent as much as the other implementations take", () => expect(MAX_BODY_BYTES).toBe(2_097_152));

  /** Send a request as it is written, and go on when it is answered. */
  async function sending(server: RunningServer, ...written: (string | Buffer)[]) {
    const socket = connect(server.port, server.host);
    // It is cut off at last while it could still be sending.
    socket.on("error", () => undefined);
    const closed = once(socket, "close");
    for (const piece of written) {
      socket.write(piece);
    }
    const [said] = (await once(socket, "data")) as [Buffer];
    return { said: said.toString(), closed, socket };
  }
  const TOO_LARGE = /^HTTP\/1\.1 413 .*\r\n\r\n\{"detail":"request body too large"\}$/s;

  it("says at once that what is announced is too long, and waits only so long for the rest", async () => {
    await withServer(echo(), async (server) => {
      const began = performance.now();
      const head = `POST / HTTP/1.1\r\nHost: a\r\nContent-Length: ${MAX_BODY_BYTES + 1}\r\n\r\n`;
      const { said, closed } = await sending(server, head);
      expect(said).toMatch(TOO_LARGE);
      expect(performance.now() - began).toBeLessThan(LINGER_MS / 2);
      await closed;
      expect(performance.now() - began).toBeGreaterThan(LINGER_MS * 0.9);
    });
  });

  it("tells one that is still sending, though nobody knew how much it would be", async () => {
    await withServer(echo(), async (server) => {
      const piece = Buffer.concat([Buffer.from("10000\r\n"), Buffer.alloc(0x10000), Buffer.from("\r\n")]);
      const head = "POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n";
      const { said, socket, closed } = await sending(server, head, ...Array.from({ length: 40 }, () => piece));
      expect(said).toMatch(TOO_LARGE);
      // It is no longer waited for once it is done.
      const began = performance.now();
      socket.write("0\r\n\r\n");
      await closed;
      expect(performance.now() - began).toBeLessThan(LINGER_MS / 2);
    });
  });

  it("binds a port the operating system chose and says which", async () => {
    // Nothing in this repository may name a port; the driver protocol is
    // built on the server reporting what it was given.
    await withServer(echo(), async (server) => {
      expect(server.port).toBeGreaterThan(0);
      expect(server.baseUrl).toBe(`http://127.0.0.1:${server.port}`);
      expect(server.host).toBe("127.0.0.1");
    });
  });

  it("carries a method, a path and a header through", async () => {
    await withServer(echo(), async (server) => {
      const response = await fetch(`${server.baseUrl}/some/where`, { headers: { Authorization: "Bearer x" } });
      expect(await response.json()).toMatchObject({
        method: "GET",
        path: "/some/where",
        authorization: "Bearer x",
        body: null,
      });
    });
  });

  it("carries a body for the methods that may have one", async () => {
    await withServer(echo(), async (server) => {
      const response = await fetch(`${server.baseUrl}/`, { method: "POST", body: '{"a":1}' });
      expect(((await response.json()) as { body: string }).body).toBe('{"a":1}');
    });
  });

  it("carries a header sent more than once as more than one value", async () => {
    // Node hands a repeated header over as a list, and joining them would
    // change what a receiver reads — a `Set-Cookie` pair being the case where
    // that matters. Driven through `toRequest` directly, because the client
    // used above folds them before they ever reach the socket.
    const message = {
      method: "GET",
      url: "/",
      headers: { "set-cookie": ["a=1", "b=2"], "x-one": "1", "x-absent": undefined },
      headersDistinct: {},
    } as unknown as IncomingMessage;
    const request = await toRequest(message, "http://127.0.0.1:1");
    expect(request.headers.getSetCookie()).toEqual(["a=1", "b=2"]);
    expect(request.headers.get("x-one")).toBe("1");
    // A header Node reports as absent is absent rather than the word.
    expect(request.headers.get("x-absent")).toBeNull();
  });

  it("has a path even when Node reports none", async () => {
    const message = { method: "GET", headers: {}, headersDistinct: {} } as unknown as IncomingMessage;
    expect(new URL((await toRequest(message, "http://127.0.0.1:1")).url).pathname).toBe("/");
  });

  it("has a method even when Node reports none", async () => {
    const message = { url: "/", headers: {}, headersDistinct: {} } as unknown as IncomingMessage;
    expect((await toRequest(message, "http://127.0.0.1:1")).method).toBe("GET");
  });

  it("carries the status and the headers back out", async () => {
    const app: ServerApp = {
      ...IDLE,
      handle: async () => new Response("no", { status: 418, headers: { "x-teapot": "yes" } }),
    };
    await withServer(app, async (server) => {
      const response = await fetch(`${server.baseUrl}/`);
      expect(response.status).toBe(418);
      expect(response.headers.get("x-teapot")).toBe("yes");
      expect(await response.text()).toBe("no");
    });
  });

  it("carries every cookie of an answer that sets several", async () => {
    const cookies = ["a=1; Path=/", "b=2; Expires=Wed, 21 Oct 2015 07:28:00 GMT", "c=3"];
    const app: ServerApp = {
      ...IDLE,
      handle: async () => {
        const response = new Response("ok");
        for (const cookie of cookies) {
          response.headers.append("set-cookie", cookie);
        }
        return response;
      },
    };
    await withServer(app, async (server) => {
      expect((await fetch(server.baseUrl)).headers.getSetCookie()).toEqual(cookies);
    });
  });

  it("answers a handler that threw rather than leaving the client hanging", async () => {
    // A client left waiting cannot tell a crash from a slow response, and
    // will wait as long as its own timeout says.
    const app: ServerApp = {
      ...IDLE,
      handle: async () => {
        throw new Error("nope");
      },
    };
    await withServer(app, async (server) => {
      const response = await fetch(`${server.baseUrl}/`);
      expect(response.status).toBe(500);
      expect(await response.json()).toEqual({ detail: "Internal Server Error" });
    });
  });

  it("refuses to resolve when the address cannot be bound", async () => {
    // Rejecting rather than waiting for a `listening` that will never come:
    // a driver that hung here would cost the harness its whole grace period.
    await withServer(echo(), async (server) => {
      await expect(serveApp(echo(), { port: server.port })).rejects.toThrow();
    });
  });

  it("serves the real application it was given", async () => {
    const { app, token } = bootstrapServer({ authMode: "dev_token" });
    await withServer(app, async (server) => {
      const health = await fetch(`${server.baseUrl}/api/health`);
      expect(health.status).toBe(200);
      const sessions = await fetch(`${server.baseUrl}/api/sessions`, {
        headers: { Authorization: `Bearer ${token}` },
      });
      expect(((await sessions.json()) as { session_id: string }[])[0]?.session_id).toBe("provide-shell");
    });
  });

  it("stops when it is closed, and closing waits until it has", async () => {
    const server = await serveApp(echo());
    const url = server.baseUrl;
    await server.close();
    await expect(fetch(url)).rejects.toThrow();
  });
});

it("waits only so long for a browser that does not read when it ends", async () => {
  const ended = new EventTarget();
  const app: ServerApp = {
    ...echo(),
    upgrade: async () => async (socket) => {
      await socket.receive(60);
      ended.dispatchEvent(new Event("ended"));
    },
  };
  const server = await serveApp(app);
  const browser = connect(server.port, server.host);
  onTestFinished(() => void browser.destroy());
  browser.write(
    "GET /ws HTTP/1.1\r\nhost: a\r\nconnection: upgrade\r\nupgrade: websocket\r\n" +
      `sec-websocket-version: 13\r\nsec-websocket-key: ${Buffer.alloc(16).toString("base64")}\r\n\r\n`,
  );
  await once(browser, "readable");
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  onTestFinished(() => void vi.useRealTimers());
  let closed = false;
  const over = once(ended, "ended");
  const closing = server.close().then(() => {
    closed = true;
  });
  await over;
  await vi.advanceTimersByTimeAsync(CLOSE_TIMEOUT_MS - 1);
  expect(closed).toBe(false);
  await vi.advanceTimersByTimeAsync(1);
  await closing;
  expect(CLOSE_TIMEOUT_MS).toBeLessThanOrEqual(10_000);
});

describe("an answer that goes on", () => {
  /** An application that has something to say whenever it is told to, and knows when nobody listens. */
  function talking() {
    let controller!: ReadableStreamDefaultController<Uint8Array>;
    let request!: Request;
    const left = vi.fn();
    const body = new ReadableStream<Uint8Array>({
      start: (one) => {
        controller = one;
      },
      cancel: left,
    });
    const app: ServerApp = {
      ...IDLE,
      handle: async (asked) => {
        request = asked;
        return new Response(body, { headers: { "Content-Type": "text/event-stream; charset=utf-8" } });
      },
    };
    const say = (text: string) => controller.enqueue(new TextEncoder().encode(text));
    return { app, say, left, end: () => controller.close(), gone: () => request.signal.aborted };
  }

  it("is sent as it comes, headers first, and ends with what is said", async () => {
    const { app, say, end } = talking();
    await withServer(app, async (server) => {
      const response = await fetch(server.baseUrl);
      expect(response.headers.get("content-type")).toBe("text/event-stream; charset=utf-8");
      const reader = (response.body as ReadableStream<Uint8Array>).getReader();
      for (const text of ["one", "two"]) {
        say(text);
        expect(new TextDecoder().decode((await reader.read()).value)).toBe(text);
      }
      end();
      expect((await reader.read()).done).toBe(true);
    });
  });

  it("ends when its reader goes, and when the server does", async () => {
    const [first, second] = [talking(), talking()];
    await withServer(first.app, async (server) => {
      const reader = new AbortController();
      await fetch(server.baseUrl, { signal: reader.signal });
      expect(first.gone()).toBe(false);
      reader.abort();
      await vi.waitFor(() => expect(first.left).toHaveBeenCalledOnce());
      expect(first.gone()).toBe(true);
    });
    await withServer(second.app, async (server) => {
      await fetch(server.baseUrl);
    });
    await vi.waitFor(() => expect(second.left).toHaveBeenCalledOnce());
  });
});
