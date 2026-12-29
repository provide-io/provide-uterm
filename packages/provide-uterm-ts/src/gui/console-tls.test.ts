//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A console whose target asks for TLS is reached over TLS, or not at all.
 *
 * Each one is a real listener that notes the first bytes it was sent, so a
 * plaintext dial is seen for what it is.
 */

import { once } from "node:events";
import { createServer, type Socket } from "node:net";
import { TLSSocket } from "node:tls";
import { afterEach, describe, expect, it } from "vitest";
import { makeGraphicalTarget } from "../graphical/index.ts";
import { certificateAddress, certificateName, selfSigned } from "../testing/tls-cert.ts";
import { dialConsole, type GraphicalSession, type GuiDeps, guiAttach } from "./index.ts";
import { rfbDialOf } from "./rfb-dial.ts";

const NAME = "console.example";
const certificate = selfSigned(certificateName(NAME), certificateAddress(Uint8Array.of(127, 0, 0, 1)));
const closing: (() => void)[] = [];
afterEach(() => {
  for (const close of closing.splice(0)) {
    close();
  }
});

const SIZE = Buffer.alloc(24);
SIZE.writeUInt16BE(8, 0);
SIZE.writeUInt16BE(4, 2);
/** Everything a console without a password says until it shows its screen. */
const HANDSHAKE = Buffer.concat([Buffer.from("RFB 003.008\n"), Buffer.from([1, 1, 0, 0, 0, 0]), SIZE]);

/** What a console does with a connection: speak RFB plainly, over TLS, or say nothing. */
type Speaks = "plain" | "tls" | "nothing";

/** A console, and what was asked of it. */
async function consoleThat(speaks: Speaks) {
  const seen: { first: string[]; names: unknown[] } = { first: [], names: [] };
  const sockets: Socket[] = [];
  const server = createServer((socket) => {
    sockets.push(socket);
    socket.on("error", () => {});
    if (speaks === "nothing") {
      return;
    }
    if (speaks === "plain") {
      socket.once("data", (chunk) => seen.first.push(chunk.toString("latin1", 0, 3)));
      socket.write(HANDSHAKE);
      return;
    }
    const secured = new TLSSocket(socket, { isServer: true, ...certificate });
    secured.on("error", () => {});
    secured.once("data", (chunk) => {
      seen.first.push(chunk.toString("latin1", 0, 3));
      seen.names.push((secured as unknown as { servername: unknown }).servername);
    });
    secured.write(HANDSHAKE);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  closing.push(() => {
    for (const socket of sockets) {
      socket.destroy();
    }
    server.close();
  });
  return { seen, sockets, port: (server.address() as { port: number }).port };
}

/** Attach the console at `endpoint` with these settings. */
async function attach(endpoint: string, config: Record<string, unknown>, more: Partial<GuiDeps> = {}) {
  const target = makeGraphicalTarget({ targetId: "t", tenantId: "acme", protocol: "rfb", endpoint, config });
  const consoles = new Map<string, GraphicalSession>();
  const answer = await guiAttach(
    {
      hub: {
        getRestSession: async () => null,
      },
      consoles,
      authz: { hasCapability: async () => true },
      targets: { get: () => target },
      resolve: async () => ["127.0.0.1"],
      ca: certificate.cert,
      ...more,
    },
    { principal: { tenantId: "acme", subjectId: "alice" }, body: { target_id: "t" } },
    "w1",
  );
  return { status: answer.status, console: consoles.get("w1")?.screenshot() };
}

const ATTACHED = { status: 200, console: { width: 8, height: 4 } };
const FAILED = { status: 502, console: undefined };

describe("a console behind TLS", () => {
  it.each([
    [`${NAME}`, { tls: true }],
    [`${NAME}`, { ssl: true }],
    [`${NAME}`, { tls: " Yes " }],
    [`rfbs://${NAME}`, {}],
    [`RFBS://${NAME}`, { tls: false }],
  ])("is reached over it: %s %j", async (host, config) => {
    const { seen, port } = await consoleThat("tls");
    expect(await attach(`${host}:${port}`, config)).toMatchObject(ATTACHED);
    await expect.poll(() => seen).toEqual({ first: ["RFB"], names: [NAME] });
  });

  it("is reached by its address, which is looked for in the certificate and never indicated", async () => {
    const { seen, port } = await consoleThat("tls");
    expect(await attach(`127.0.0.1:${port}`, { tls: true })).toMatchObject(ATTACHED);
    await expect.poll(() => seen.names).toEqual([false]);
  });

  it("has to be the one its target names", async () => {
    const { seen, port } = await consoleThat("tls");
    expect(await attach(`other.example:${port}`, { tls: true })).toEqual(FAILED);
    expect(await attach(`${NAME}:${port}`, { tls: true }, { ca: undefined })).toEqual(FAILED);
    expect(seen.first).toEqual([]);
  });

  it.each(["tls_insecure", "ssl_insecure"])("may be anybody when the target says %s", async (key) => {
    const { seen, port } = await consoleThat("tls");
    const config = { tls: true, [key]: true };
    expect(await attach(`other.example:${port}`, config, { ca: undefined })).toMatchObject(ATTACHED);
    await expect.poll(() => seen.first).toEqual(["RFB"]);
  });

  it("is never spoken to in the clear, not even when it speaks no TLS", async () => {
    const { seen, port, sockets } = await consoleThat("plain");
    expect(await attach(`${NAME}:${port}`, { tls: true })).toEqual(FAILED);
    expect(seen.first).not.toContain("RFB");
    // And the socket is not left behind.
    if (!(sockets[0] as Socket).destroyed) {
      await once(sockets[0] as Socket, "close");
    }
  });

  it("stays when it has answered in time", async () => {
    const { port } = await consoleThat("tls");
    const target = makeGraphicalTarget({
      endpoint: `127.0.0.1:${port}`,
      config: { tls: true, connect_timeout_s: 0.3 },
    });
    const console = await dialConsole({ get: () => target }, "acme", "t", {
      blockPrivate: false,
      ca: certificate.cert,
    });
    closing.push(() => console.destroy());
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(console.destroyed).toBe(false);
  });

  it("says that it was the time that ran out", async () => {
    const { port } = await consoleThat("nothing");
    const target = makeGraphicalTarget({
      endpoint: `127.0.0.1:${port}`,
      config: { tls: true, connect_timeout_s: 0.05 },
    });
    const dialled = dialConsole({ get: () => target }, "acme", "t", { blockPrivate: false });
    await expect(dialled).rejects.toThrow("timed out securing the connection");
  });

  it("is given up on when it does not answer in time", async () => {
    const { port, sockets } = await consoleThat("nothing");
    expect(await attach(`${NAME}:${port}`, { tls: true, connect_timeout_s: 0.05 })).toEqual(FAILED);
    if (!(sockets[0] as Socket).destroyed) {
      sockets[0]?.resume();
      await once(sockets[0] as Socket, "close");
    }
  });
});

describe("a console without TLS", () => {
  it.each([{}, { tls: false }, { ssl: "off" }, { tls_insecure: true }])("is reached plainly: %j", async (config) => {
    const { seen, port } = await consoleThat("plain");
    expect(await attach(`${NAME}:${port}`, config)).toMatchObject(ATTACHED);
    await expect.poll(() => seen.first).toEqual(["RFB"]);
  });
});

describe("what a target's settings say", () => {
  const dial = (config: Record<string, unknown>) =>
    rfbDialOf(makeGraphicalTarget({ protocol: "rfb", endpoint: `${NAME}:5900`, config }));

  it("is nothing, unless they say it", () => {
    expect(dial({})).toEqual({ host: NAME, port: 5900, tls: false, tlsInsecure: false, connectTimeoutS: 5 });
  });

  it("has to include where the console is", () => {
    expect(() => rfbDialOf(makeGraphicalTarget({ protocol: "rfb" }))).toThrow("endpoint is required for protocol rfb");
  });

  it.each([true, 1, -1, "1", "true", "YES", " on "])("is yes: %j", (value) => {
    expect(dial({ tls: value }).tls).toBe(true);
    expect(dial({ tls_insecure: value }).tlsInsecure).toBe(true);
  });

  it.each([false, 0, "0", "false", "No", "off", "", "maybe", null, undefined, [1], { a: 1 }])("is no: %j", (value) => {
    expect(dial({ tls: value }).tls).toBe(false);
    expect(dial({ tls_insecure: value }).tlsInsecure).toBe(false);
  });

  it.each([
    [2, 2],
    [0.5, 0.5],
    [" 7.5 ", 7.5],
    [true, 1],
    [0, 5],
    [-1, 5],
    ["soon", 5],
    [null, 5],
    [Number.NaN, 5],
    ["inf", 60],
    [1e300, 60],
    [[3], 5],
  ])("is a wait of %j read as %d", (value, seconds) => {
    expect(dial({ connect_timeout_s: value }).connectTimeoutS).toBe(seconds);
  });
});
