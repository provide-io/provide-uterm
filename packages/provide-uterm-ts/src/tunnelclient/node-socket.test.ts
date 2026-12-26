//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The WebSocket of a tunnel: what is sent and read, and how it ends. */

import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo, Socket } from "node:net";
import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { WS_OPEN_TIMEOUT } from "../defaults/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { tunnelServer } from "../testing/tunnel-server.ts";
import { bytesOf, connectTunnelSocket, frameOf, TunnelEnded } from "./node-socket.ts";

const { receive_limits } = loadGolden<{ receive_limits: { bytes: number; accepted: boolean }[] }>(
  "tunnelclient_golden.json",
);

const never = new AbortController().signal;

afterEach(() => {
  vi.useRealTimers();
});

/** Both ends of a tunnel. */
async function tunnel(headers = {}) {
  const server = await tunnelServer();
  const socket = await connectTunnelSocket(`${server.url.replace("http", "ws")}/tunnel/t1`, headers, never);
  return { socket, far: await server.tunnel() };
}

describe("the WebSocket of a tunnel", () => {
  it.each(receive_limits)("counts the header in a $bytes byte message", async ({ bytes, accepted }) => {
    const { socket, far } = await tunnel();
    const closed = once(far.ws, "close");
    // Neither fragment alone reaches the limit. The complete tunnel message does.
    far.ws.send(Buffer.from([1, 0]), { fin: false });
    far.ws.send(Buffer.alloc(bytes - 2, 65));
    if (accepted) {
      const frame = frameOf(await socket.recv());
      expect(frame?.channel).toBe(1);
      expect(frame?.payload.byteLength).toBe(bytes - 2);
      await socket.close();
      expect((await closed)[0]).toBe(1000);
    } else {
      await expect(socket.recv()).rejects.toThrow(TunnelEnded);
      expect((await closed)[0]).toBe(1009);
    }
  });

  it.each([0, -1, 1.5, 16_777_217, Number.NaN])("refuses a limit of %s before connecting", async (maxMessageBytes) => {
    const opening = connectTunnelSocket("ws://127.0.0.1:1/", {}, never, undefined, { maxMessageBytes });
    await expect(opening).rejects.toThrow(RangeError);
  });

  it("carries messages both ways, in order, and shows who it is", async () => {
    const { socket, far } = await tunnel({ Authorization: "Bearer w" });
    expect(far.headers.authorization).toBe("Bearer w");
    expect(socket.isOpen()).toBe(true);
    await socket.send(Buffer.from([1, 0, 65]));
    await vi.waitFor(() => expect(far.text(1)).toBe("A"));
    const first = socket.recv();
    far.ws.send(Buffer.from([9]));
    expect(await first).toEqual(Buffer.from([9]));
    // More than may wait at once.
    for (let index = 0; index < 100; index += 1) {
      far.ws.send(String(index));
    }
    for (let index = 0; index < 100; index += 1) {
      expect(await socket.recv()).toBe(String(index));
    }
    const closed = once(far.ws, "close");
    await socket.close();
    expect((await closed)[0]).toBe(1000);
    expect(socket.isOpen()).toBe(false);
  });

  it("gives what came before its end, and then says that this is it", async () => {
    const { socket, far } = await tunnel();
    far.ws.send("last");
    far.ws.close();
    await vi.waitFor(() => expect(socket.isOpen()).toBe(false));
    expect(await socket.recv()).toBe("last");
    await expect(socket.recv()).rejects.toThrow(TunnelEnded);
    await expect(socket.send(Buffer.from("x"))).rejects.toMatchObject({ name: "EOFError" });
    await socket.close();
  });

  it("is not kept waiting by a server that does not say goodbye", async () => {
    const { socket, far } = await tunnel();
    far.ws.pause();
    const start = performance.now();
    await socket.close();
    expect(performance.now() - start).toBeGreaterThan(900);
  });

  it("ends with a server that makes no sense, or takes nothing", async () => {
    const senseless = await tunnel();
    (senseless.far.ws as unknown as { _socket: Socket })._socket.write(Buffer.from([0xff, 0xff]));
    await expect(senseless.socket.recv()).rejects.toThrow(TunnelEnded);

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { socket, far } = await tunnel();
    far.ws.pause();
    const sending = socket.send(Buffer.alloc(50_000_000));
    vi.advanceTimersByTime(30_000);
    await expect(sending).rejects.toThrow(TunnelEnded);
  });

  it("opens none where there is none, or that is not wanted any more", async () => {
    await expect(connectTunnelSocket("http://h/", {}, never)).rejects.toThrow("the server names no WebSocket");
    await expect(connectTunnelSocket("ws://127.0.0.1:1/", {}, never)).rejects.toThrow("ECONNREFUSED");
    await expect(connectTunnelSocket("ws://127.0.0.1:1/", {}, AbortSignal.abort())).rejects.toThrow("aborted");
    const stop = new AbortController();
    const connecting = connectTunnelSocket("ws://127.0.0.1:1/", {}, stop.signal);
    stop.abort();
    await expect(connecting).rejects.toThrow("aborted");
  });

  it.each([
    ["its reason", '{"detail": " insufficient\\u001b[2J privileges "}', "insufficient[2J privileges"],
    ["none that is text", '{"detail": 5}', "Unexpected server response: 403"],
    ["an empty one", '{"detail": ""}', "Unexpected server response: 403"],
    ["a list", "[]", "Unexpected server response: 403"],
    ["no JSON", "not for you", "Unexpected server response: 403"],
    ["more than anybody should", `{"detail": "${"x".repeat(65_536)}"}`, "Unexpected server response: 403"],
  ])("opens none that is refused, and gives what the server says: %s", async (_what, body, why) => {
    const http = createServer((_, response) => response.writeHead(403).end(body));
    http.listen(0, "127.0.0.1");
    await once(http, "listening");
    onTestFinished(() => void http.close());
    const url = `ws://127.0.0.1:${(http.address() as AddressInfo).port}/`;
    await expect(connectTunnelSocket(url, {}, never)).rejects.toThrow(new Error(why));
  });

  it("waits no longer for a refusal to end than for an answer to begin", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const http = createServer((_, response) => void response.writeHead(403).write("{"));
    http.listen(0, "127.0.0.1");
    await once(http, "listening");
    onTestFinished(() => void http.close());
    const refused = connectTunnelSocket(`ws://127.0.0.1:${(http.address() as AddressInfo).port}/`, {}, never);
    const said = expect(refused).rejects.toThrow("Unexpected server response: 403");
    await once(http, "request");
    for (let turn = 0; turn < 50; turn += 1) {
      await new Promise((resolve) => setImmediate(resolve));
    }
    await vi.advanceTimersByTimeAsync(WS_OPEN_TIMEOUT * 1000);
    await said;
  });

  it("reads frames, of whichever kind", () => {
    expect(bytesOf("é")).toEqual(Buffer.from("é"));
    expect(frameOf("\x01\x00a")).toEqual({ channel: 1, flags: 0, payload: Buffer.from("a") });
    expect(frameOf("a")).toBeUndefined();
  });
});
