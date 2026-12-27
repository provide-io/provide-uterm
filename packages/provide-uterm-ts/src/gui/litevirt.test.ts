//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The console of a machine on a litevirt host: how it is asked for, and what comes over the call. */

import { once } from "node:events";
import { type AddressInfo, createConnection, createServer } from "node:net";
import { type Duplex, PassThrough } from "node:stream";
import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { makeGraphicalTarget } from "../graphical/index.ts";
import { type ConsoleCall, consoleSays, grpcMessage, litevirtHost } from "../testing/litevirt.ts";
import { recording } from "../testing/recording-logger.ts";
import { certificateName, selfSigned } from "../testing/tls-cert.ts";
import {
  ATTACH_EGRESS_REFUSED,
  ATTACH_HANDSHAKE_FAILED,
  ATTACH_LITEVIRT_FAILED,
  ATTACH_TIMEOUT_S,
  dialConsole,
  type GraphicalSession,
  guiAttach,
  LITEVIRT_TIMEOUT_S,
} from "./index.ts";
import { decodeVncData, encodeVncData, MAX_MESSAGE } from "./proxy-vnc.ts";

const PLAIN = { vm_name: "vm1", insecure_no_tls: true };

function targetAt(endpoint: string, config: Record<string, unknown>) {
  return makeGraphicalTarget({ targetId: "t", tenantId: "acme", protocol: "litevirt", endpoint, config });
}

/** Dial the console at `endpoint` as a browser's relay does. */
function dial(endpoint: string, config: Record<string, unknown> = PLAIN, ca?: string): Promise<Duplex> {
  return dialConsole({ get: () => targetAt(endpoint, config) }, "acme", "t", {
    blockPrivate: false,
    resolve: async () => ["127.0.0.1"],
    ca,
  });
}

/** Dial a console, and collect what it says. */
async function dialled(endpoint: string) {
  const console = await dial(endpoint);
  onTestFinished(() => void console.destroy());
  const said: Buffer[] = [];
  console.on("data", (data: Buffer) => said.push(data));
  const over = new Promise<string>((resolve) => {
    console.on("error", ({ message }) => resolve(message));
    console.on("end", () => resolve("the end"));
  });
  return { console, over, said: () => Buffer.concat(said).toString("latin1") };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("the message that carries a console", () => {
  it.each([0, 1, 127, 128, 16_383, 16_384, 70_000])("holds %d bytes", (size) => {
    const data = Buffer.alloc(size, 7);
    const message = encodeVncData(data);
    expect(message[0]).toBe(0);
    expect(message.readUInt32BE(1)).toBe(message.length - 5);
    expect(decodeVncData(message.subarray(5))).toEqual(data);
    // The tag, and a length in as few bytes as there can be.
    expect(message.length - 5 - size).toBe(1 + Math.max(1, Math.ceil(size.toString(2).length / 7)));
  });

  it("is what others make of it", () => {
    // `protoc --encode` of the vendored `vnc.proto`, with the five bytes of gRPC before it.
    expect(encodeVncData(Buffer.from("RFB")).toString("hex")).toBe("00000000050a03524642");
    expect(decodeVncData(Buffer.alloc(0))).toEqual(Buffer.alloc(0));
  });

  it("may have fields that nobody knows yet", () => {
    const others = [
      [0x10, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01], // field 2: a number of 64 bits
      [0x19, 1, 2, 3, 4, 5, 6, 7, 8], // field 3: eight bytes
      [0x22, 2, 0x0a, 0x0a], // field 4: bytes
      [0x2d, 1, 2, 3, 4], // field 5: four bytes
    ];
    const message = Buffer.from([...others.flat(), 0x0a, 2, 104, 105, ...others.flat()]);
    expect(decodeVncData(message).toString()).toBe("hi");
  });

  it("may have a number that takes more room than it has to", () => {
    expect(decodeVncData(Buffer.from([0x0a, 0x82, 0x80, 0x80, 0x80, 0x80, 0x01, 104, 105])).toString()).toBe("hi");
    const longest = [0x10, ...Array(9).fill(0x80), 0x01];
    expect(decodeVncData(Buffer.from([...longest, 0x0a, 1, 104])).toString()).toBe("h");
  });

  it.each([
    [[...Array(10).fill(0x80), 0x01], "does not end"],
    [[0x0a, 5, 1], "cut off"],
    [[0x0a], "cut off"],
    [[0x19, 1], "cut off"],
    [[0x0b], "none of its own"],
    [Array(12).fill(0x80), "does not end"],
  ])("is refused when it is none: %j", (bytes, reason) => {
    expect(() => decodeVncData(Buffer.from(bytes as number[]))).toThrow(reason);
  });
});

describe("a call for a console", () => {
  it("names the machine, and takes RFB both ways", async () => {
    const { endpoint, calls } = await litevirtHost();
    const { console, said, over } = await dialled(endpoint);
    const [call] = calls as [ConsoleCall];
    expect(call.headers).toMatchObject({
      ":method": "POST",
      ":scheme": "http",
      ":path": "/litevirt.v1.LiteVirt/ProxyVNC",
      ":authority": endpoint,
      "content-type": "application/grpc",
      te: "trailers",
      "x-vm-name": "vm1",
    });
    // However the network cuts it up.
    const message = consoleSays(Buffer.from("RFB 003.008\n"));
    call.stream.write(message.subarray(0, 3));
    await new Promise((resolve) => setTimeout(resolve, 20));
    call.stream.write(
      Buffer.concat([message.subarray(3), consoleSays(Buffer.from("one")), grpcMessage(Buffer.alloc(0))]),
    );
    call.say(Buffer.alloc(9000, "x"));
    await vi.waitFor(() => expect(said()).toBe(`RFB 003.008\none${"x".repeat(9000)}`));
    // What is written at once arrives as one message.
    console.write("first");
    console.write(Buffer.alloc(300, 1));
    await vi.waitFor(() => expect(call.heard).toEqual([Buffer.from("first"), Buffer.alloc(300, 1)]));
    // It is told that nothing more comes, and may still say something.
    console.end("last");
    await vi.waitFor(() => expect(call.hasEnded).toBe(true));
    expect(call.heard.at(-1)?.toString()).toBe("last");
    call.say(Buffer.from("bye"));
    call.end();
    expect(await over).toBe("the end");
    expect(said().endsWith("bye")).toBe(true);
  });

  it("is over, connection and all, when either side ends it", async () => {
    const { endpoint, calls, sessions } = await litevirtHost();
    const { over } = await dialled(endpoint);
    calls[0]?.end();
    expect(await over).toBe("the end");
    await vi.waitFor(() => expect(sessions.size).toBe(0));

    const console = await dial(endpoint);
    expect(sessions.size).toBe(1);
    console.destroy();
    await vi.waitFor(() => expect(sessions.size).toBe(0));
  });

  it("is over when what comes is no HTTP/2 any more", async () => {
    const { port, calls } = await litevirtHost();
    const closed: Promise<void>[] = [];
    const unexpected: Error[] = [];
    let breaking = false;
    const between = createServer((near) => {
      const far = createConnection(port, "127.0.0.1");
      // Either peer may hang up while the other is still writing a final frame.
      for (const [socket, peer] of [
        [near, far],
        [far, near],
      ] as const) {
        socket.on("error", (error: NodeJS.ErrnoException) => {
          if (!breaking || (error.code !== "ECONNRESET" && error.code !== "EPIPE")) unexpected.push(error);
          peer.destroy();
        });
        closed.push(
          new Promise((resolve) =>
            socket.once("close", () => {
              peer.destroy();
              resolve();
            }),
          ),
        );
      }
      near.pipe(far).pipe(near);
      broken = () => near.write(Buffer.alloc(4096, 0xff));
    });
    let broken = () => {};
    between.listen(0, "127.0.0.1");
    await once(between, "listening");
    onTestFinished(async () => {
      between.close();
      await Promise.all(closed);
      expect(unexpected).toEqual([]);
    });
    const { over } = await dialled(`127.0.0.1:${(between.address() as AddressInfo).port}`);
    expect(calls).toHaveLength(1);
    breaking = true;
    broken();
    expect(await over).toBe("Protocol error");
  });

  it("has all of it said when nothing more is to be", async () => {
    const { endpoint, calls } = await litevirtHost();
    const { console } = await dialled(endpoint);
    console.end("last");
    await once(console, "finish");
    await vi.waitFor(() => expect(calls[0]?.heard).toEqual([Buffer.from("last")]));
  });

  it("is there to the last word when the host has ended the call before that is read", async () => {
    const { endpoint, calls, sessions } = await litevirtHost();
    const console = await dial(endpoint);
    onTestFinished(() => void console.destroy());
    const [call] = calls as [ConsoleCall];
    // An empty message says nothing, and ends nothing.
    call.say(Buffer.alloc(0));
    call.say(Buffer.from("last words"));
    console.end();
    call.end();
    await vi.waitFor(() => expect(call.stream.closed).toBe(true));
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(console.errored).toBeNull();
    expect(Buffer.concat(await console.toArray()).toString()).toBe("last words");
    await vi.waitFor(() => expect(sessions.size).toBe(0));
  });

  it("takes a message as large as any may be", async () => {
    const { endpoint, calls } = await litevirtHost();
    const { said } = await dialled(endpoint);
    const largest = Buffer.concat([Buffer.from([0x0a, 0xfb, 0xff, 0xff, 0x01]), Buffer.alloc(MAX_MESSAGE - 5, "x")]);
    calls[0]?.stream.write(grpcMessage(largest));
    await vi.waitFor(() => expect(said()).toHaveLength(MAX_MESSAGE - 5));
  });

  it("leaves a picture room on its way, and lets the host open nothing", async () => {
    const { endpoint, sessions } = await litevirtHost();
    const console = await dial(endpoint);
    onTestFinished(() => void console.destroy());
    const [session] = sessions;
    const room = 2 * 1024 * 1024;
    expect(session?.remoteSettings).toMatchObject({ enablePush: false, initialWindowSize: room });
    await vi.waitFor(() => expect(session?.state.remoteWindowSize).toBe(2 * room));
  });

  it("names no machine when its target does not", async () => {
    const { endpoint, calls } = await litevirtHost();
    const console = await dial(endpoint, { vm_name: 7, insecure_no_tls: true });
    onTestFinished(() => void console.destroy());
    expect(calls[0]?.headers["x-vm-name"]).toBe("");
  });

  it("may be of a later kind of gRPC", async () => {
    const { endpoint } = await litevirtHost((call) => call.accept({ "content-type": "application/grpc+proto" }));
    const console = await dial(endpoint);
    onTestFinished(() => void console.destroy());
    expect(console.destroyed).toBe(false);
  });

  it("does not take more than is asked for", async () => {
    const { endpoint, calls } = await litevirtHost();
    const console = await dial(endpoint);
    onTestFinished(() => void console.destroy());
    const [call] = calls as [ConsoleCall];
    const piece = consoleSays(Buffer.alloc(16_000, 7));
    let sent = 0;
    // Until the host has to wait, as it has to with nobody looking.
    const full = () => call.stream.writableNeedDrain && call.stream.writableLength > 8 * 1024 * 1024;
    while (!full()) {
      call.stream.write(piece);
      sent += 16_000;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(call.stream.writableLength).toBeGreaterThan(1024 * 1024);
    expect(console.readableLength).toBeLessThan(1024 * 1024);
    let seen = 0;
    for await (const data of console) {
      seen += (data as Buffer).length;
      if (seen === sent) {
        break;
      }
    }
    expect(seen).toBe(sent);
  });

  it.each<[string, (call: ConsoleCall) => void, string]>([
    [
      "fails",
      (call) => call.end({ "grpc-status": "14", "grpc-message": "the%20VM%20stopped" }),
      "litevirt ended the call with status 14: the VM stopped",
    ],
    [
      "fails with something that is no text",
      (call) => call.end({ "grpc-status": "2", "grpc-message": "%zz" }),
      "litevirt ended the call with status 2: %zz",
    ],
    [
      "fails with a story",
      (call) => call.end({ "grpc-status": "2", "grpc-message": "x".repeat(1000) }),
      `litevirt ended the call with status 2: ${"x".repeat(200)}`,
    ],
    ["fails without a reason", (call) => call.end({ "grpc-status": "3" }), "litevirt ended the call with status 3: "],
    ["says nothing", (call) => call.end({ other: "1" }), "litevirt ended the call without a word"],
    [
      "ends within a message",
      (call) => {
        call.stream.write(consoleSays(Buffer.from("RFB")).subarray(0, 6));
        call.end();
      },
      "litevirt ended the call within a message",
    ],
    [
      "ends within the start of one",
      (call) => {
        call.stream.write(Buffer.alloc(2));
        call.end();
      },
      "litevirt ended the call within a message",
    ],
    [
      "compresses",
      (call) => call.stream.write(grpcMessage(Buffer.from("x"), 1)),
      "litevirt sent a compressed message, which nobody asked for",
    ],
    [
      "sends something huge",
      (call) => {
        const prefix = grpcMessage(Buffer.alloc(0));
        prefix.writeUInt32BE(MAX_MESSAGE + 1, 1);
        call.stream.write(prefix);
      },
      `litevirt sent a message of ${MAX_MESSAGE + 1} bytes`,
    ],
    [
      "sends something else",
      (call) => call.stream.write(grpcMessage(Buffer.from([0x0f]))),
      "litevirt sent a message that is none of its own",
    ],
    ["hangs up", (call) => call.stream.session?.destroy(), "litevirt ended the call without a word"],
    ["takes it back", (call) => call.stream.close(8), "litevirt ended the call without a word"],
    ["breaks off", (call) => call.stream.close(2), "Stream closed with error code NGHTTP2_INTERNAL_ERROR"],
  ])("is over when the host %s", async (_what, act, reason) => {
    const { endpoint, calls, sessions } = await litevirtHost();
    const { over } = await dialled(endpoint);
    act(calls[0] as ConsoleCall);
    expect(await over).toBe(reason);
    await vi.waitFor(() => expect(sessions.size).toBe(0));
  });
});

describe("a console nobody is looking at", () => {
  it("is over too when the connection goes away", async () => {
    const { endpoint, calls } = await litevirtHost();
    const console = await dial(endpoint);
    onTestFinished(() => void console.destroy());
    const over = once(console, "error");
    const [call] = calls as [ConsoleCall];
    for (let sent = 0; sent < 100; sent += 1) {
      call.say(Buffer.alloc(16_000, 7));
    }
    await vi.waitFor(() => expect(console.readableLength).toBeGreaterThan(0));
    await new Promise((resolve) => setTimeout(resolve, 50));
    call.stream.session?.destroy();
    expect((await over)[0]).toMatchObject({ message: "the connection to litevirt is gone" });
  });
});

describe("a host that has no console to give", () => {
  it.each<[string, (call: ConsoleCall) => void, string]>([
    [
      "knows no such machine",
      ({ stream }) =>
        stream.respond(
          { ":status": 200, "content-type": "application/grpc", "grpc-status": "5", "grpc-message": "no such vm" },
          { endStream: true },
        ),
      "litevirt ended the call with status 5: no such vm",
    ],
    [
      "is done before it began",
      ({ stream }) =>
        stream.respond({ ":status": 200, "content-type": "application/grpc", "grpc-status": "0" }, { endStream: true }),
      "litevirt ended the call",
    ],
    ["is no gRPC server", ({ stream }) => stream.respond({ ":status": 200 }), "does not speak gRPC: it answered 200"],
    [
      "is some other server",
      ({ stream }) => stream.respond({ ":status": 200, "content-type": "text/html" }),
      "does not speak gRPC: it answered 200",
    ],
    [
      "has nothing there",
      ({ stream }) => stream.respond({ ":status": 404, "content-type": "application/grpc" }),
      "does not speak gRPC: it answered 404",
    ],
    ["resets the call", ({ stream }) => stream.close(7), "NGHTTP2_REFUSED_STREAM"],
    ["hangs up", ({ stream }) => stream.session?.destroy(), "litevirt closed the connection"],
  ])("%s", async (_what, answer, reason) => {
    const { endpoint, sessions } = await litevirtHost(answer);
    await expect(dial(endpoint)).rejects.toThrow(reason);
    await vi.waitFor(() => expect(sessions.size).toBe(0));
  });

  it("leaves nothing to wait for", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { endpoint } = await litevirtHost(({ stream }) => stream.close(7));
    await expect(dial(endpoint)).rejects.toThrow("NGHTTP2_REFUSED_STREAM");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not speak HTTP/2 at all", async () => {
    const server = createServer((socket) => {
      socket.on("error", () => undefined);
      socket.end("SSH-2.0-x\r\n");
    }).listen(0, "127.0.0.1");
    await once(server, "listening");
    onTestFinished(() => void server.close());
    await expect(dial(`127.0.0.1:${(server.address() as AddressInfo).port}`)).rejects.toThrow();
  });

  it("does not answer in time", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    let hasCalled = (): void => undefined;
    const called = new Promise<void>((resolve) => {
      hasCalled = resolve;
    });
    const { endpoint, sessions } = await litevirtHost(() => hasCalled());
    const refused = expect(dial(endpoint)).rejects.toThrow("timed out asking litevirt for the console");
    await called;
    vi.advanceTimersByTime(LITEVIRT_TIMEOUT_S * 1000);
    await refused;
    await vi.waitFor(() => expect(sessions.size).toBe(0));
  });

  it("is not asked for a machine whose name cannot be said", async () => {
    const { endpoint, calls, sessions } = await litevirtHost();
    await expect(dial(endpoint, { ...PLAIN, vm_name: "a\nb" })).rejects.toThrow("none that could be sent");
    expect(calls).toEqual([]);
    await vi.waitFor(() => expect(sessions.size).toBe(0));
  });
});

describe("the way to the host", () => {
  const NAME = "virt.example";
  const certificate = selfSigned(certificateName(NAME));

  it("is over TLS, with whoever has the name", async () => {
    const { port, calls } = await litevirtHost(undefined, certificate);
    const console = await dial(`dns:///${NAME}:${port}`, { vm_name: "vm1" }, certificate.cert);
    onTestFinished(() => void console.destroy());
    expect(calls[0]?.headers).toMatchObject({ ":scheme": "https", ":authority": `${NAME}:${port}` });

    await expect(dial(`other.example:${port}`, {}, certificate.cert)).rejects.toThrow("altnames");
    await expect(dial(`${NAME}:${port}`, {})).rejects.toThrow("self-signed");
    // It has no setting that would take whoever answers.
    await expect(dial(`${NAME}:${port}`, { tls_insecure: true })).rejects.toThrow("self-signed");
    expect(calls).toHaveLength(1);
  });

  it("is over nothing but HTTP/2", async () => {
    const { createServer: createTlsServer } = await import("node:tls");
    let hasClosed = false;
    const server = createTlsServer({ ...certificate }, (socket) => socket.on("error", () => undefined));
    server.on("connection", (socket) => {
      socket.on("close", () => {
        hasClosed = true;
      });
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    onTestFinished(() => void server.close());
    const { port } = server.address() as AddressInfo;
    await expect(dial(`${NAME}:${port}`, {}, certificate.cert)).rejects.toThrow("the server does not speak h2");
    await vi.waitFor(() => expect(hasClosed).toBe(true));
  });

  it.each([true, "true", 1, "yes"])("is without TLS only for the one word: %j", async (word) => {
    const first: number[] = [];
    const server = createServer((socket) => {
      socket.on("error", () => undefined);
      socket.once("data", (data: Buffer) => {
        first.push(data[0] as number);
        socket.destroy();
      });
    }).listen(0, "127.0.0.1");
    await once(server, "listening");
    onTestFinished(() => void server.close());
    const endpoint = `127.0.0.1:${(server.address() as AddressInfo).port}`;
    await expect(dial(endpoint, { insecure_no_tls: word })).rejects.toThrow();
    // HTTP/2 begins with `PRI`, a TLS handshake with 22.
    expect(first).toEqual([word === true ? 80 : 22]);
  });

  it("is without TLS only on this machine", async () => {
    const connect = vi.fn(async () => new PassThrough());
    const dialTo = (addresses: string[]) =>
      dialConsole({ get: () => targetAt("localhost:1", PLAIN) }, "acme", "t", {
        blockPrivate: false,
        resolve: async () => addresses,
        connect,
      });
    for (const elsewhere of ["192.0.2.1", "2001:db8::1", "10.0.0.1"]) {
      await expect(dialTo(["127.0.0.1", elsewhere]), elsewhere).rejects.toThrow("only for a host that is this machine");
    }
    expect(connect).not.toHaveBeenCalled();
  });

  it("is to an address in brackets when it has colons", async () => {
    const { endpoint, calls } = await litevirtHost();
    const connections: string[] = [];
    const connect = async (address: string, port: number) => {
      connections.push(`${address} ${port}`);
      const socket = createConnection(Number(endpoint.split(":")[1]), "127.0.0.1");
      await once(socket, "connect");
      return socket;
    };
    const target = targetAt("[::1]:9443", PLAIN);
    const console = await dialConsole({ get: () => target }, "acme", "t", { blockPrivate: false, connect });
    onTestFinished(() => void console.destroy());
    expect(connections).toEqual(["::1 9443"]);
    expect(calls[0]?.headers[":authority"]).toBe("[::1]:9443");
  });
});

describe("attaching the console of a litevirt host", () => {
  const SIZE = Buffer.alloc(24);
  SIZE.writeUInt16BE(2, 0);
  SIZE.writeUInt16BE(1, 2);
  const HANDSHAKE = Buffer.concat([Buffer.from("RFB 003.008\n"), Buffer.from([1, 1, 0, 0, 0, 0]), SIZE]);

  async function attach(endpoint: string, config: Record<string, unknown> = PLAIN) {
    const consoles = new Map<string, GraphicalSession>();
    onTestFinished(() => consoles.get("w1")?.close?.());
    const { logger, lines } = recording();
    const answer = await guiAttach(
      {
        hub: { getRestSession: async () => null },
        consoles,
        authz: { hasCapability: async () => true },
        targets: { get: () => targetAt(endpoint, config) },
        resolve: async () => ["127.0.0.1"],
        logger,
      },
      { principal: { tenantId: "acme", subjectId: "alice" }, body: { target_id: "t" } },
      "w1",
    );
    return { answer, console: consoles.get("w1"), said: JSON.stringify(lines) };
  }

  it("shows its screen, and takes keys and clicks", async () => {
    const { endpoint, calls } = await litevirtHost((call) => call.accept().say(HANDSHAKE));
    const { answer, console } = await attach(endpoint);
    expect(answer).toEqual({ status: 200, body: { ok: true, target_id: "t" } });
    const update = Buffer.alloc(16 + 8);
    update.writeUInt16BE(1, 2);
    update.writeUInt16BE(2, 8);
    update.writeUInt16BE(1, 10);
    update.set([1, 2, 3, 0, 4, 5, 6, 0], 16);
    calls[0]?.say(update);
    await vi.waitFor(() => expect([...(console?.screenshot().pixels ?? [])]).toEqual([3, 2, 1, 255, 6, 5, 4, 255]));
    console?.injectKey(0x61, true);
    await vi.waitFor(() => expect(calls[0]?.heard.at(-1)).toEqual(Buffer.from([4, 1, 0, 0, 0, 0, 0, 0x61])));
  });

  it("tells whoever asked no more than that it did not work", async () => {
    const { endpoint } = await litevirtHost(({ stream }) => stream.respond({ ":status": 503 }));
    const refused = await attach(endpoint);
    expect(refused.answer).toEqual({ status: 500, body: { error: ATTACH_LITEVIRT_FAILED } });
    expect(refused.said).not.toContain("it answered 503");
    expect(refused.said).toContain("gui_attach_litevirt_failed");

    const { endpoint: other } = await litevirtHost((call) => call.accept().say(Buffer.from("HTTP/1.1 200 OK")));
    expect((await attach(other)).answer).toEqual({ status: 502, body: { error: ATTACH_HANDSHAKE_FAILED } });

    expect((await attach("rfb://h:1")).answer.status).toBe(403);
    expect((await attach("192.0.2.1:9443")).answer).toEqual({ status: 403, body: { error: ATTACH_EGRESS_REFUSED } });
  });

  it("does not wait for ever for a console that says nothing", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { endpoint, calls, sessions } = await litevirtHost((call) => call.accept());
    const attached = attach(endpoint);
    await vi.waitFor(() => expect(calls).toHaveLength(1));
    await vi.waitFor(() => expect(vi.getTimerCount()).toBe(1));
    await vi.advanceTimersByTimeAsync(ATTACH_TIMEOUT_S * 1000);
    expect((await attached).answer).toEqual({ status: 502, body: { error: ATTACH_HANDSHAKE_FAILED } });
    await vi.waitFor(() => expect(sessions.size).toBe(0));
  });
});
