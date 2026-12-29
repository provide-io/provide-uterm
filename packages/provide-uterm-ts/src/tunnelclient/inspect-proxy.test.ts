//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The proxy whose traffic is seen through a tunnel: what goes where, and who decides. */

import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer, type IncomingMessage, request, type ServerResponse } from "node:http";
import { type AddressInfo, connect } from "node:net";
import { brotliCompressSync, deflateRawSync, deflateSync, gzipSync, zstdCompressSync } from "node:zlib";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { tunnelServer } from "../testing/tunnel-server.ts";
import { CHANNEL_DATA, CHANNEL_HTTP, CHANNEL_TCP } from "../tunnel/index.ts";
import { actionOf, type InspectLimits, InspectProxy } from "./inspect-proxy.ts";
import { InterceptGate } from "./intercept.ts";
import { connectTunnelSocket } from "./node-socket.ts";

type Handler = (request: IncomingMessage, response: ServerResponse, body: Buffer) => void;

interface Said {
  method?: string;
  headers?: Record<string, string | string[]>;
  body?: string | Buffer;
}

/** A proxy in front of `handler`, with a tunnel. */
async function inspected(handler: Handler, limits: Partial<InspectLimits> = {}, gate = new InterceptGate(30)) {
  const seen: { url: string; headers: string[]; body: string }[] = [];
  const target = createServer(async (incoming, response) => {
    const chunks: Buffer[] = [];
    for await (const chunk of incoming) {
      chunks.push(chunk);
    }
    const body = Buffer.concat(chunks);
    seen.push({ url: String(incoming.url), headers: incoming.rawHeaders, body: body.toString() });
    handler(incoming, response, body);
  }).listen(0, "127.0.0.1");
  await once(target, "listening");
  const server = await tunnelServer();
  const tunnel = await connectTunnelSocket(server.url.replace("http", "ws"), {}, new AbortController().signal);
  const lines: string[] = [];
  const targetPort = (target.address() as AddressInfo).port;
  const proxy = new InspectProxy(tunnel, gate, targetPort, (line) => lines.push(line), limits);
  const local = proxy.server().listen(0, "127.0.0.1");
  await once(local, "listening");
  await proxy.open();
  const receiving = proxy.receive();
  onTestFinished(async () => {
    await tunnel.close();
    await receiving;
    for (const each of [local, target]) {
      each.close();
      each.closeAllConnections();
    }
  });
  const far = await server.tunnel();
  const { port } = local.address() as AddressInfo;
  /** Ask the proxy for `path`. */
  const ask = async (path: string, { method = "GET", headers = {}, body }: Said = {}) => {
    const asked = request({ host: "127.0.0.1", port, path, method, headers, agent: false });
    asked.end(body);
    const [response] = (await once(asked, "response")) as [IncomingMessage];
    const chunks: Buffer[] = [];
    for await (const chunk of response) {
      chunks.push(chunk);
    }
    return { status: response.statusCode, response, body: Buffer.concat(chunks) };
  };
  const events = (type?: string): Record<string, unknown>[] =>
    far.frames
      .filter(({ channel }) => channel === CHANNEL_HTTP)
      .map(({ payload }) => JSON.parse(Buffer.from(payload).toString()))
      .filter((event) => type === undefined || event.type === type);
  const act = (action: Record<string, unknown>) => far.say(CHANNEL_HTTP, JSON.stringify(action));
  return { seen, far, ask, events, act, lines, gate, port, targetPort };
}

const ok: Handler = (_request, response) => void response.end("ok");
const b64 = (text: string) => Buffer.from(text).toString("base64");

describe("a proxy that is looked into", () => {
  it("passes on what is asked and answered, and shows both", async () => {
    const { seen, far, ask, events, lines, targetPort } = await inspected((_request, response) => {
      response.writeHead(201, "Made", [
        ["set-cookie", "a=1"],
        ["Set-Cookie", "b=2"],
        ["content-type", "text/plain"],
        ["connection", "x-mine"],
        ["x-mine", "1"],
      ] as unknown as string[]);
      response.end("answer");
    });
    await vi.waitFor(() =>
      expect(far.controls()).toEqual([
        { type: "open", channel: CHANNEL_HTTP, tunnel_type: "http", local_port: targetPort },
      ]),
    );
    const { status, response, body } = await ask("/a%3Fb?c=%20d", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Two": "2",
        Connection: "X-Gone, close",
        "X-Gone": "1",
        TE: "gzip",
      },
      body: "{}",
    });
    expect([status, response.statusMessage, body.toString()]).toEqual([201, "Made", "answer"]);
    expect(response.headers).toMatchObject({ "set-cookie": ["a=1", "b=2"], "content-length": "6" });
    expect(response.headers).not.toHaveProperty("x-mine");
    expect(seen).toHaveLength(1);
    expect(seen[0]).toMatchObject({ url: "/a%3Fb?c=%20d", body: "{}" });
    const names = seen[0]?.headers.filter((_name, index) => index % 2 === 0).map((name) => name.toLowerCase());
    expect(names?.sort()).toEqual(["connection", "content-length", "content-type", "host", "x-two"]);
    expect(seen[0]?.headers).toContain(`127.0.0.1:${targetPort}`);

    await vi.waitFor(() => expect(events()).toHaveLength(3));
    const [state, asked, answered] = events();
    expect(state).toEqual({
      type: "http_intercept_state",
      enabled: false,
      inspect_enabled: true,
      timeout_s: 30,
      timeout_action: "forward",
    });
    expect(asked).toMatchObject({
      type: "http_req",
      id: "r1",
      method: "POST",
      url: "/a%3Fb?c=%20d",
      intercepted: false,
      body_size: 2,
      body_b64: b64("{}"),
    });
    expect(asked?.headers).toMatchObject({ "x-two": "2", "x-gone": "1" });
    expect(answered).toMatchObject({
      type: "http_res",
      id: "r1",
      status: 201,
      status_text: "Made",
      body_size: 6,
      body_b64: b64("answer"),
    });
    expect(answered?.headers).toMatchObject({ "set-cookie": "a=1, b=2" });
    expect(Math.abs(Number(asked?.ts) - Date.now() / 1000)).toBeLessThan(60);
    expect(answered?.duration_ms).toBeGreaterThanOrEqual(0);
    expect(lines[0]).toBe("\u2192 POST /a%3Fb (2B)");
    expect(lines[1]).toMatch(/^\u2190 201 POST \/a%3Fb \(\d+ms, 6B\)$/);
    await vi.waitFor(() => expect(far.text(CHANNEL_DATA)).toBe(`${lines.join("\n")}\n`));
  });

  it("passes encoded answers on as they came, and shows what they say", async () => {
    const encoded: Record<string, Buffer> = {
      gzip: gzipSync("plain"),
      "x-gzip": gzipSync("plain"),
      br: brotliCompressSync("plain"),
      zstd: zstdCompressSync("plain"),
      deflate: deflateSync("plain"),
      "identity, deflate": deflateRawSync("plain"),
      "gzip, br": brotliCompressSync(gzipSync("plain")),
      // These cannot be read, for one reason or another.
      "gzip,": Buffer.from("plain"),
      unknown: Buffer.from("plain"),
      "br,br,br,br,br": Buffer.from("plain"),
    };
    const { ask, events } = await inspected((incoming, response) => {
      const name = decodeURIComponent(String(incoming.url).slice(1));
      response.setHeader("content-encoding", name);
      response.end(encoded[name]);
    });
    for (const [name, sent] of Object.entries(encoded)) {
      const { response, body } = await ask(`/${encodeURIComponent(name)}`);
      expect(body).toEqual(sent);
      expect(response.headers["content-encoding"]).toBe(name);
    }
    await vi.waitFor(() => expect(events("http_res")).toHaveLength(10));
    expect(events("http_res").map(({ body_b64 }) => body_b64)).toEqual(Array(10).fill(b64("plain")));
  });

  it("keeps the length of a body that is not there", async () => {
    const { ask } = await inspected((incoming, response) => {
      response.writeHead(incoming.url === "/304" ? 304 : 200, { "content-length": 7 });
      response.end();
    });
    expect((await ask("/", { method: "HEAD" })).response.headers["content-length"]).toBe("7");
    expect((await ask("/304")).status).toBe(304);
  });

  it("answers itself when the target does not, or nobody can make sense of it", async () => {
    const { ask, port, events } = await inspected(
      (incoming, response) => {
        if (incoming.url === "/broken") {
          response.destroy();
        } else if (incoming.url === "/long") {
          response.end("x".repeat(101));
        }
      },
      { targetTimeoutMs: 200, maxBodyBytes: 100 },
    );
    for (const [path, why] of [
      ["/broken", "Bad Gateway: socket hang up"],
      ["/long", "Bad Gateway: the body is too large"],
      ["/silent", "Bad Gateway: the target took too long"],
    ] as const) {
      const { status, body } = await ask(path);
      expect([status, body.toString()]).toEqual([502, why]);
    }
    expect((await ask("*", { method: "OPTIONS" })).status).toBe(400);
    const refused = await ask("/", { method: "POST", body: "x".repeat(101) });
    expect([refused.status, refused.body.toString()]).toEqual([413, "Request body refused"]);
    expect(events("http_res")).toEqual([]);

    const logs = sdkLogs();
    // One that leaves in the middle of what it says.
    const socket = connect(port, "127.0.0.1");
    socket.write("POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\nab");
    await new Promise((resolve) => setTimeout(resolve, 50));
    socket.destroy();
    await vi.waitFor(() =>
      expect(logs.find(({ message }) => message === "inspect_request_failed")?.error).toBe("ECONNRESET"),
    );
    expect((await ask("/broken")).status).toBe(502);
  });

  it("asks for nothing after a question mark that nothing follows", async () => {
    const { ask, seen } = await inspected(ok);
    await ask("/a?");
    await ask("/a??");
    expect(seen.map(({ url }) => url)).toEqual(["/a", "/a??"]);
  });
});

describe("who decides on a request", () => {
  const holding = () => {
    const gate = new InterceptGate(30);
    gate.enabled = true;
    return gate;
  };

  it("holds it until somebody does", async () => {
    const { ask, act, events, far, seen } = await inspected(ok, {}, holding());
    const asking = ask("/", { method: "POST", headers: { "x-a": "1" }, body: "old" });
    await vi.waitFor(() => expect(events("http_req")).toHaveLength(1));
    expect(events("http_req")[0]).toMatchObject({ intercepted: true });
    far.say(CHANNEL_TCP, "of another kind");
    act({ type: "http_action", id: "r9", action: "forward" });
    act({ type: "http_action" });
    act({
      type: "http_action",
      id: "r1",
      action: "modify",
      headers: { "x-b": "2", Host: "evil" },
      body_b64: b64("newer"),
    });
    expect((await asking).status).toBe(200);
    expect(seen[0]?.body).toBe("newer");
    expect(seen[0]?.headers).toEqual(expect.arrayContaining(["x-b", "2", "content-length", "5"]));
    expect(seen[0]?.headers).not.toContain("x-a");
    expect(seen[0]?.headers).not.toContain("evil");

    // What is not changed stays.
    const second = ask("/", { method: "POST", headers: { "x-a": "1" }, body: "old" });
    await vi.waitFor(() => expect(events("http_req")).toHaveLength(2));
    act({ type: "http_action", id: "r2", action: "modify", body_b64: "?" });
    act({ type: "http_action", id: "r2", action: "forward" });
    await second;
    expect(seen[1]?.body).toBe("old");
    expect(seen[1]?.headers).toContain("x-a");
  });

  it("drops it when told to", async () => {
    const { ask, act, events, seen } = await inspected(ok, {}, holding());
    const asking = ask("/");
    await vi.waitFor(() => expect(events("http_req")).toHaveLength(1));
    act({ type: "http_intercept_toggle" });
    act({ type: "http_inspect_toggle", enabled: 0 });
    act({ type: "http_action", id: "r1", action: "other" });
    act({ type: "http_action", id: "r1", action: "modify", body_b64: "?" });
    act({ type: "http_action", id: "r1", action: "drop" });
    const { status, body } = await asking;
    expect([status, body.toString()]).toEqual([502, "Request dropped by interceptor"]);
    expect(seen).toEqual([]);
    await vi.waitFor(() => expect(events("http_res")).toHaveLength(1));
    expect(events("http_res")[0]).toMatchObject({ id: "r1", status: 502, status_text: "Dropped", body_size: 0 });
  });

  it("lets go of all when holding is turned off, and shows nothing when that is", async () => {
    const { ask, act, events, far } = await inspected(ok, {}, holding());
    const states = () => events("http_intercept_state").map((state) => [state.enabled, state.inspect_enabled]);
    const asking = ask("/");
    await vi.waitFor(() => expect(events("http_req")).toHaveLength(1));
    act({ type: "http_intercept_toggle", enabled: false });
    expect((await asking).status).toBe(200);
    act({ type: "http_intercept_toggle", enabled: true });
    far.ws.send(JSON.stringify({ type: "http_inspect_toggle", enabled: false }));
    await vi.waitFor(() =>
      expect(states()).toEqual([
        [true, true],
        [false, true],
        [true, true],
        [false, false],
      ]),
    );
    const shown = events().length;
    expect((await ask("/")).status).toBe(200);
    act({ type: "http_inspect_toggle", enabled: true });
    await vi.waitFor(() => expect(states().at(-1)).toEqual([false, true]));
    expect(events()).toHaveLength(shown + 1);
  });

  it("lets go of all when the tunnel ends, and goes on", async () => {
    const { ask, events, far, seen } = await inspected(ok, {}, holding());
    const asking = ask("/");
    await vi.waitFor(() => expect(events("http_req")).toHaveLength(1));
    far.ws.terminate();
    expect((await asking).status).toBe(200);
    expect((await ask("/")).status).toBe(200);
    expect(seen).toHaveLength(2);
  });
});

describe("what viewers ask for", () => {
  const corpus = new URL("../../../../spec/inspect_actions.json", import.meta.url);
  const rows: { text: string; accept: boolean }[] = JSON.parse(readFileSync(corpus, "utf8"));
  it("checks every shared action", () => expect(rows).toHaveLength(46));
  it.each(rows)("is an action or nothing: $text", ({ text, accept }) => {
    expect(actionOf(text) !== undefined).toBe(accept);
    expect(actionOf(Buffer.from([CHANNEL_HTTP, 0, ...Buffer.from(text)])) !== undefined).toBe(accept);
    expect(actionOf(Buffer.from([CHANNEL_TCP, 0, ...Buffer.from(text)]))).toBeUndefined();
  });

  it("is text", () => {
    const invalid = Buffer.from('{"type":"http_action","id":"\xff"}', "latin1");
    expect(actionOf(Buffer.from([CHANNEL_HTTP, 0, ...invalid]))).toBeUndefined();
    expect(actionOf(new Uint8Array([1]))).toBeUndefined();
  });
});
