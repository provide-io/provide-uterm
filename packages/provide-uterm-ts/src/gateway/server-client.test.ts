//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What an SSH gateway asks of the server, and what it makes of strange answers. */

import { generateKeyPairSync, verify } from "node:crypto";
import { once } from "node:events";
import { writeFileSync } from "node:fs";
import { type AddressInfo, createServer, type Server, type Socket } from "node:net";
import { join } from "node:path";
import { createServer as createTlsServer } from "node:tls";
import { deflateSync } from "node:zlib";
import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { WebSocketServer } from "ws";
import { scratch } from "../testing/live-gateway.ts";
import { certificateAddress, selfSigned } from "../testing/tls-cert.ts";
import {
  agentFor,
  ask,
  MAX_ANSWER_BYTES,
  NoAnswerError,
  NoSshLoginError,
  NotLetInError,
  NotOpenedError,
  ServerClient,
  type ServerClientOptions,
} from "./server-client.ts";

const said = vi.hoisted(() => ({ warnings: [] as unknown[] }));
vi.mock("../telemetry/index.ts", async (original) => ({
  ...(await original<object>()),
  getLogger: () => ({ warn: (fields: object, event: string) => said.warnings.push([event, fields]) }),
}));

const { privateKey: KEY, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
const VISITOR = { fingerprint: `SHA256:${"A".repeat(43)}`, address: "192.0.2.7" };
const PERSON = { subject: "alice", role: "viewer", sessions: [{ session_id: "s", display_name: "S" }] };
const LOOPBACK = "127.0.0.1";

afterEach(() => {
  said.warnings.length = 0;
  vi.unstubAllEnvs();
});

/** What a server sends that answers so. */
function answer(status: number, body: unknown, ...headers: string[]): Buffer {
  const content = Buffer.isBuffer(body) ? body : Buffer.from(JSON.stringify(body));
  const head = [`HTTP/1.1 ${status} X`, `Content-Length: ${content.length}`, "Connection: close", ...headers, "", ""];
  return Buffer.concat([Buffer.from(head.join("\r\n")), content]);
}

/** Answers every request with the same bytes, and keeps what it was asked. */
async function serverWith(sent: Buffer, { slowly = "", stays = false, make = createServer as never } = {}) {
  const asked: string[] = [];
  const serve = (socket: Socket) => {
    let request = "";
    socket.on("error", () => undefined);
    socket.on("data", async (data) => {
      request += data.toString("latin1");
      if (!request.includes("\r\n\r\n")) {
        return;
      }
      asked.push(request);
      request = "";
      socket.write(sent);
      for (const char of slowly) {
        await new Promise((resolve) => setTimeout(resolve, 20));
        socket.write(char);
      }
      if (!stays) {
        socket.end();
      }
    });
  };
  const listener = (make as (serve: (socket: Socket) => void) => Server)(serve);
  const sockets = new Set<Socket>();
  listener.on("connection", (socket) => sockets.add(socket));
  listener.on("tlsClientError", () => undefined);
  listener.listen(0, LOOPBACK);
  await once(listener, "listening");
  onTestFinished(() => {
    listener.close();
    for (const socket of sockets) {
      socket.destroy();
    }
  });
  return { address: `${LOOPBACK}:${(listener.address() as AddressInfo).port}`, asked, listener };
}

const clientOf = (url: string, more: Partial<ServerClientOptions> = {}) =>
  new ServerClient({ url, gatewayId: "office", key: KEY, ...more });

async function clientWith(sent: Buffer, more: Partial<ServerClientOptions> = {}, how = {}) {
  const { address, asked } = await serverWith(sent, how);
  return { client: clientOf(`http://${address}`, more), asked };
}

/** What the pass of a request says, once its signature was found good. */
function claimsIn(request: string | undefined) {
  const [, header, claims, signature] = /^authorization: UtermGateway ([^.]+)\.([^.]+)\.(\S+)$/im.exec(
    request ?? "",
  ) as unknown as [string, string, string, string];
  const signed = Buffer.from(`${header}.${claims}`);
  const how = { key: publicKey, dsaEncoding: "ieee-p1363" } as const;
  expect(verify("sha256", signed, how, Buffer.from(signature, "base64url"))).toBe(true);
  return JSON.parse(Buffer.from(claims, "base64url").toString());
}

describe("the server's address", () => {
  it.each([
    ["http://uterm.example.com", "the server's address must be https, unless its host is loopback"],
    ["ftp://127.0.0.1", "must be an http(s) URL without a user, a query or a fragment"],
    ["", "must be an http(s) URL without a user, a query or a fragment"],
    ["https://a@b.example", "must be an http(s) URL without a user, a query or a fragment"],
    ["https://h/?x", "must be an http(s) URL without a user, a query or a fragment"],
  ])("is one that a pass may go to: %s", (url, why) => {
    expect(() => clientOf(url)).toThrow(why);
  });

  it.each(["", "Office", "-x", "a".repeat(64)])("is asked by a gateway whose id a server takes: %s", (gatewayId) => {
    expect(() => clientOf("https://uterm.example.com", { gatewayId })).toThrow(
      "a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -",
    );
  });

  it("has the page for keys below it", () => {
    const client = clientOf("https://Uterm.example.com:443/base//");
    expect(client.url).toBe("https://uterm.example.com/base");
    expect(client.keysPage).toBe("https://uterm.example.com/base/app/ssh-keys");
    expect(clientOf("https://h.example/X").url).toBe("https://h.example/X");
  });
});

describe("a question", () => {
  it("carries a pass of its own", async () => {
    const { client, asked } = await clientWith(answer(200, { known: true }), { now: () => 1_800_000_000.5 });
    expect([await client.isKnown(VISITOR), await client.isKnown(VISITOR)]).toEqual([true, true]);
    expect(asked[0]?.startsWith("POST /api/gateway/key HTTP/1.1\r\n")).toBe(true);
    const claims = asked.map(claimsIn);
    expect(claims[0].jti).not.toBe(claims[1].jti);
    for (const { jti: _jti, ...rest } of claims) {
      expect(rest).toEqual({
        iss: "office",
        aud: client.url,
        iat: 1_800_000_000,
        exp: 1_800_000_030,
        act: "key",
        fp: VISITOR.fingerprint,
        ip: VISITOR.address,
      });
    }
  });

  it("is asked now", async () => {
    const { client, asked } = await clientWith(answer(200, { known: false }));
    expect(await client.isKnown(VISITOR)).toBe(false);
    const { iat } = claimsIn(asked[0]);
    expect(Math.abs(iat - Date.now() / 1000)).toBeLessThan(60);
  });

  it("is who somebody is", async () => {
    const { client, asked } = await clientWith(answer(200, PERSON));
    const sessions = [{ sessionId: "s", displayName: "S" }];
    expect(await client.person(VISITOR)).toEqual({ subject: "alice", role: "viewer", sessions });
    expect(asked[0]?.startsWith("GET /api/gateway/sessions HTTP/1.1\r\n")).toBe(true);
    expect(asked[0]).toContain("\r\nAccept-Encoding: identity\r\n");
  });

  it("may be answered at length, but no longer than that", async () => {
    const padded = (size: number) => answer(200, Buffer.from(JSON.stringify({ known: true }).padStart(size)));
    expect(await (await clientWith(padded(MAX_ANSWER_BYTES))).client.isKnown(VISITOR)).toBe(true);
    const { client } = await clientWith(padded(MAX_ANSWER_BYTES + 1));
    await expect(client.isKnown(VISITOR)).rejects.toThrow(NoAnswerError);
  });

  it("is not waited for when its answer never stops coming", async () => {
    const head = Buffer.from("HTTP/1.1 200 OK\r\nContent-Length: 40\r\nConnection: close\r\n\r\n");
    const slowly = JSON.stringify({ known: true }).padStart(40);
    const { client } = await clientWith(head, { answerTimeoutMs: 200 }, { slowly });
    await expect(client.isKnown(VISITOR)).rejects.toThrow(NoAnswerError);
  });

  it("goes to no proxy of the environment", async () => {
    const proxy = await serverWith(answer(502, {}));
    for (const name of ["http_proxy", "https_proxy", "all_proxy", "ws_proxy", "HTTP_PROXY", "ALL_PROXY"]) {
      vi.stubEnv(name, `http://${proxy.address}`);
    }
    vi.stubEnv("NODE_USE_ENV_PROXY", "1");
    const { client, asked } = await clientWith(answer(200, { known: true }));
    expect(await client.isKnown(VISITOR)).toBe(true);
    await expect(client.terminal(VISITOR, "s")).rejects.toThrow(NoAnswerError);
    expect(asked[1]?.startsWith("GET /ws/browser/s/term HTTP/1.1\r\n")).toBe(true);
    const claims = claimsIn(asked[1]);
    expect([claims.act, claims.sid]).toEqual(["open", "s"]);
    expect(proxy.asked).toEqual([]);
  });

  it("may have something to send", async () => {
    const { address, asked } = await serverWith(answer(200, [1]));
    const url = `http://${address}/x`;
    const question = { method: "POST", url, authorization: "Bearer t", json: { name: "é" } };
    expect(await ask(agentFor(url), question)).toEqual({ status: 200, body: [1] });
    expect(asked[0]).toContain("\r\nContent-Type: application/json\r\nContent-Length: 13\r\n");
  });
});

describe("nobody is let in", () => {
  it.each([
    ["in JSON", { detail: "Not Found" }],
    ["in words", Buffer.from("not found")],
  ])("by a server that knows no such door, and says so %s", async (_how, body) => {
    const { client } = await clientWith(answer(404, body));
    await expect(client.isKnown(VISITOR)).rejects.toThrow(NoSshLoginError);
    await expect(client.person(VISITOR)).rejects.toThrow(NoSshLoginError);
    expect(said.warnings).toEqual([
      ["gateway_no_ssh_login", {}],
      ["gateway_no_ssh_login", {}],
    ]);
  });

  it("who may not", async () => {
    const { client } = await clientWith(answer(401, { detail: "authentication required" }));
    await expect(client.person(VISITOR)).rejects.toThrow(NotLetInError);
    await expect(client.terminal(VISITOR, "s")).rejects.toThrow(NotLetInError);
    const { client: other } = await clientWith(answer(403, { detail: "insufficient privileges" }));
    await expect(other.terminal(VISITOR, "s")).rejects.toThrow(NotOpenedError);
    // At this door it is the gateway that is not let in, which says nothing about the key.
    await expect(client.isKnown(VISITOR)).rejects.toThrow(NoAnswerError);
  });

  it.each<[string, Buffer]>([
    ["a refusal", answer(429, { detail: "too many requests" })],
    ["a server that has just started", answer(503, { detail: "the server has just started: try again in a moment" })],
    ["another status", answer(500, { known: true, ...PERSON })],
    ["nearly the right one", answer(201, { known: true, ...PERSON })],
    ["nothing said", answer(200, {})],
    ["a list", answer(200, [])],
    ["null", answer(200, null)],
    ["text for a yes", answer(200, { known: "true", subject: 5, role: "viewer", sessions: [] })],
    ["a number for a yes", answer(200, { known: 1, subject: "alice", role: null, sessions: [] })],
    ["no sessions", answer(200, { subject: "alice", role: "viewer", sessions: null })],
    ["a session that is text", answer(200, { ...PERSON, sessions: ["s"] })],
    ["a session without a name", answer(200, { ...PERSON, sessions: [{ session_id: "s" }] })],
    ["an id that is a number", answer(200, { ...PERSON, sessions: [{ session_id: 5, display_name: "S" }] })],
    ["a name that is a number", answer(200, { ...PERSON, sessions: [{ session_id: "s", display_name: 5 }] })],
    ["no JSON", answer(200, Buffer.from("known"))],
    ["no UTF-8", answer(200, Buffer.from('{"known": true, "x": "\xff"}', "latin1"))],
    ["much of nothing", answer(200, Buffer.from("[".repeat(100_000)))],
    [
      "what is compressed",
      answer(200, deflateSync(JSON.stringify({ known: true, ...PERSON })), "Content-Encoding: deflate"),
    ],
    ["another address", answer(302, { known: true, ...PERSON }, "Location: /api/gateway/elsewhere")],
    ["an end", Buffer.alloc(0)],
    ["another protocol", Buffer.from("SSH-2.0-x\r\n")],
    ["an answer cut off", Buffer.from('HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{"known": true}')],
  ])("by %s", async (_what, sent) => {
    const { client, asked } = await clientWith(sent);
    await expect(client.isKnown(VISITOR)).rejects.toThrow(NoAnswerError);
    await expect(client.person(VISITOR)).rejects.toThrow(NoAnswerError);
    await expect(client.terminal(VISITOR, "s")).rejects.toThrow(NoAnswerError);
    // No redirect was followed.
    expect(asked).toHaveLength(3);
  });

  it("by a server that says nothing, or is not there", async () => {
    const { client } = await clientWith(Buffer.alloc(0), { answerTimeoutMs: 100 }, { stays: true });
    const { address, listener } = await serverWith(Buffer.alloc(0));
    listener.close();
    await once(listener, "close");
    for (const nobody of [client, clientOf(`http://${address}`)]) {
      await expect(nobody.isKnown(VISITOR)).rejects.toThrow(NoAnswerError);
      await expect(nobody.terminal(VISITOR, "s")).rejects.toThrow(NoAnswerError);
    }
  });

  it("and the log says why", async () => {
    for (const body of [{ known: true }, Buffer.from("no")]) {
      const { client } = await clientWith(answer(418, body));
      for (const question of [client.isKnown(VISITOR), client.person(VISITOR), client.terminal(VISITOR, "s")]) {
        await question.catch(() => undefined);
      }
    }
    const { client } = await clientWith(Buffer.alloc(0));
    await client.terminal(VISITOR, "s").catch(() => undefined);
    await client.isKnown(VISITOR).catch(() => undefined);
    expect(said.warnings).toEqual(
      expect.arrayContaining([
        ["gateway_key_not_checked", { status: 418 }],
        ["gateway_sessions_not_told", { status: 418 }],
        ["gateway_terminal_refused", { status: 418 }],
        ["gateway_no_answer", { error: "SyntaxError" }],
        ["gateway_no_terminal", { error: "ECONNRESET" }],
        ["gateway_no_answer", { error: "ECONNRESET" }],
      ]),
    );
    expect(said.warnings).toHaveLength(8);
  });
});

describe("a terminal", () => {
  async function terminalOf(serve: (socket: import("ws").WebSocket) => void, more: Partial<ServerClientOptions> = {}) {
    const sockets = new WebSocketServer({ host: LOOPBACK, port: 0 });
    sockets.on("connection", serve);
    await once(sockets, "listening");
    onTestFinished(() => {
      sockets.close();
      for (const socket of sockets.clients) {
        socket.terminate();
      }
    });
    const client = clientOf(`http://${LOOPBACK}:${(sockets.address() as AddressInfo).port}`, more);
    return client.terminal(VISITOR, "s");
  }

  it("says what the server says, what came with the answer first, and how it ended", async () => {
    const heard: string[] = [];
    const terminal = await terminalOf((socket) => {
      socket.send("one");
      socket.on("message", (data) => {
        heard.push(data.toString());
        socket.send("two");
        socket.close(4403, "over");
      });
    });
    const shown: string[] = [];
    for await (const text of terminal.messages) {
      shown.push(text);
      if (text === "one") {
        await terminal.send("é");
      }
    }
    expect([shown, heard, await terminal.ended]).toEqual([["one", "two"], ["é"], { code: 4403, reason: "over" }]);
    await expect(terminal.send("late")).rejects.toThrow();
    await terminal.close();
  });

  it("may be sent much at once, but not more than that", async () => {
    const terminal = await terminalOf(
      (socket) => {
        socket.on("error", () => undefined);
        socket.send("x".repeat(1000));
        socket.send("x".repeat(1001));
      },
      { maxFrameBytes: 1000 },
    );
    const shown: string[] = [];
    for await (const text of terminal.messages) {
      shown.push(text);
    }
    expect(shown).toEqual(["x".repeat(1000)]);
    expect((await terminal.ended).code).toBe(1006);
  });

  it("is closed here, whether or not the server answers", async () => {
    let end: ((code: number) => void) | undefined;
    const ended = new Promise((resolve) => {
      end = resolve;
    });
    const terminal = await terminalOf((socket) => socket.on("close", (code) => end?.(code)));
    await terminal.close();
    expect(await ended).toBe(1000);
    const deaf = await terminalOf((socket) => socket.pause());
    const began = Date.now();
    await deaf.close();
    expect(Date.now() - began).toBeGreaterThanOrEqual(900);
  });
});

describe("the certificate of the server", () => {
  it("is checked at every door", async () => {
    const { cert, key } = selfSigned(certificateAddress(new Uint8Array([127, 0, 0, 1])));
    const directory = scratch();
    const caFile = join(directory, "ca.pem");
    writeFileSync(caFile, cert);
    const make = ((serve: (socket: Socket) => void) => createTlsServer({ cert, key }, serve)) as never;
    const { address, asked } = await serverWith(answer(200, { known: true }), { make });
    vi.stubEnv("NODE_TLS_REJECT_UNAUTHORIZED", "0");
    const stranger = clientOf(`https://${address}`);
    await expect(stranger.isKnown(VISITOR)).rejects.toThrow(NoAnswerError);
    await expect(stranger.terminal(VISITOR, "s")).rejects.toThrow(NoAnswerError);
    expect(asked).toEqual([]);
    const friend = clientOf(`https://${address}`, { caFile });
    expect(await friend.isKnown(VISITOR)).toBe(true);
    await expect(friend.terminal(VISITOR, "s")).rejects.toThrow(NoAnswerError);
    expect(asked).toHaveLength(2);
    writeFileSync(caFile, "nothing");
    expect(() => clientOf(`https://${address}`, { caFile })).toThrow(`${caFile} holds no certificate`);
    writeFileSync(caFile, "-----BEGIN CERTIFICATE-----\nnothing\n-----END CERTIFICATE-----\n");
    expect(() => clientOf(`https://${address}`, { caFile })).toThrow(`${caFile} holds no certificate`);
    expect(() => clientOf(`https://${address}`, { caFile: join(directory, "missing") })).toThrow("ENOENT");
  });
});
