//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A console in somebody's browser: who may have it, and what reaches it. */

import { once } from "node:events";
import { Duplex } from "node:stream";
import { afterEach, describe, expect, it, vi } from "vitest";
import * as gui from "../gui/index.ts";
import { listeningConsole, takenOver } from "../testing/console.ts";
import { must } from "../testing/golden.ts";
import { ask, bearer, converse, serve } from "../testing/served.ts";
import type { FakeSocket } from "../testing/socket-harness.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import { CONSOLE_CLOSE_TIMEOUT_MS, CONSOLE_WRITE_TIMEOUT_MS } from "./vnc-socket.ts";

vi.mock("../gui/index.ts", { spy: true });

const ROOT = bearer("root", ["admin"], "acme");
const SCREEN = [...Buffer.from("RFB 003.008\n")];
const HELLO = [...SCREEN, 1, 1];
const KEY = [4, 1, 0, 0, 0, 0, 0, 65];
const CLICK = [5, 1, 0, 2, 0, 3];
const PASTE = [6, 0, 0, 0, 0, 0, 0, 2, 104, 105];
const UPDATE = [3, 0, 0, 0, 0, 0, 0, 8, 0, 4];

afterEach(() => {
  vi.useRealTimers();
  vi.mocked(gui.dialConsole).mockReset();
});

function build(endpoint = "127.0.0.1:1", document: Record<string, unknown> = {}): BootstrappedServer {
  return serve([{ session_id: "s1", input_mode: "hijack" }], {
    graphical_targets: [
      { target_id: "console", tenant_id: "acme", protocol: "rfb", target_address: endpoint },
      { target_id: "stub", tenant_id: "acme", protocol: "memory" },
    ],
    ...document,
  });
}

async function open(server: BootstrappedServer, path: string, who = ROOT): Promise<FakeSocket> {
  return (await converse(server, path, who)) as FakeSocket;
}

const say = (socket: FakeSocket, ...bytes: number[]) => socket.type(Buffer.from(bytes).toString("latin1"));

/** What a console heard, without what the relay itself keeps asking for. */
const typed = (heard: readonly number[]) =>
  Buffer.from(heard).toString("latin1").replaceAll("\x03\x01\0\0\0\0\xff\xff\xff\xff", "");
const text = (...bytes: number[]) => Buffer.from(bytes).toString("latin1");

describe("a console in a browser", () => {
  it("is shown, and hears what the holder of the lease sends", async () => {
    const { endpoint, heard, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const lease = await takenOver(server, ROOT);
    const socket = await open(server, `${lease}/gui/vnc?target_id=console`);
    await vi.waitFor(() => expect(socket.bytes).toEqual(SCREEN));
    // However the browser cuts it up.
    await say(socket, ...HELLO.slice(0, 5));
    await say(socket, ...HELLO.slice(5), ...KEY.slice(0, 3));
    await say(socket, ...KEY.slice(3), ...UPDATE);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...KEY, ...UPDATE)));
    // One request, and the console is asked again and again.
    await vi.waitFor(() => expect(heard.length).toBeGreaterThan(HELLO.length + KEY.length + UPDATE.length + 10));

    const ended = once(sockets[0] as (typeof sockets)[0], "close");
    await socket.leave();
    await ended;
  });

  const leaseOf = ({ hub }: BootstrappedServer) => must(hub.registry.get("s1")?.hijackSession, "the lease");

  it.each<[string, (server: BootstrappedServer) => unknown]>([
    ["is released", ({ hub }) => hub.forceReleaseHijack("s1")],
    ["has expired", (server) => Object.assign(leaseOf(server), { leaseExpiresAt: server.hub.monotonic() })],
    ["is another's", (server) => Object.assign(leaseOf(server), { hijackId: "another" })],
    ["went with its worker", ({ hub }) => hub.registry.discard("s1")],
  ])("hears nothing more once the lease %s, and is still shown", async (_what, end) => {
    const { endpoint, heard, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`);
    await say(socket, ...HELLO, ...KEY, ...CLICK, ...PASTE);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...KEY, ...CLICK, ...PASTE)));
    await end(server);
    await say(socket, ...KEY, ...CLICK, ...PASTE, ...UPDATE);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...KEY, ...CLICK, ...PASTE, ...UPDATE)));
    sockets[0]?.write(Buffer.of(7));
    await vi.waitFor(() => expect(socket.bytes).toEqual([...SCREEN, 7]));
    await socket.leave();
  });

  const CLICK = [5, 1, 0, 9, 0, 9];
  const PASTE = [6, 0, 0, 0, 0, 0, 0, 1, 120];
  const CTRL = [4, 1, 0, 0, 0, 0, 0xff, 0xe3];

  it.each(
    (["released", "expired", "taken over", "gone with the worker"] as const).flatMap((end) =>
      [
        { what: "a key", input: CTRL, released: [4, 0, 0, 0, 0, 0, 0xff, 0xe3] },
        { what: "a click", input: CLICK, released: [5, 0, 0, 9, 0, 9] },
        { what: "a paste", input: PASTE, released: [] },
      ].map((one) => ({ end, ...one })),
    ),
  )("takes $what until the lease is $end, and holds nothing down for the next", async ({ end, input, released }) => {
    const { endpoint, heard } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const lease = await takenOver(server, ROOT);
    const socket = await open(server, `${lease}/gui/vnc?target_id=console`);
    await say(socket, ...HELLO, ...input);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...input)));

    const { hub } = server;
    if (end === "expired") {
      (hub.registry.get("s1")?.hijackSession as { leaseExpiresAt: number }).leaseExpiresAt = hub.monotonic();
    } else if (end === "gone with the worker") {
      vi.spyOn(hub.registry, "get").mockReturnValue(undefined);
    } else {
      expect((await ask(server, "POST", `${lease}/release`, {}, ROOT)).status).toBe(200);
      if (end === "taken over") {
        expect((await ask(server, "POST", "/worker/s1/hijack/acquire", {}, ROOT)).status).toBe(200);
      }
    }
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...input, ...released)));
    await say(socket, ...input, ...UPDATE);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...input, ...released, ...UPDATE)));
    await socket.leave();
  });

  it("has nothing held down by a browser that is gone, however much the console had to say", async () => {
    const { endpoint, heard, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`);
    await say(socket, ...HELLO, ...CTRL);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...CTRL)));
    socket.broken = true;
    const ended = once(sockets[0] as (typeof sockets)[0], "close");
    sockets[0]?.write(Buffer.alloc(1 << 20));
    await ended;
    expect(typed(heard)).toBe(text(...HELLO, ...CTRL, 4, 0, 0, 0, 0, 0, 0xff, 0xe3));
  });

  it("leaves out a text message that is no bytes", async () => {
    const { endpoint, heard } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`);
    await say(socket, ...HELLO);
    await socket.type("\u20ac");
    await say(socket, ...KEY);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...KEY)));
    await socket.leave();
  });

  it("is over when the console goes away", async () => {
    const { endpoint, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`);
    await say(socket, ...HELLO);
    await vi.waitFor(() => expect(socket.bytes).toEqual(SCREEN));
    sockets[0]?.end();
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1000, reason: "eof" }));
  });

  it("is over when what the browser says is no RFB, or the browser is gone", async () => {
    const { endpoint, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const garbled = await open(server, path);
    await say(garbled, ...HELLO, 99);
    await vi.waitFor(() => expect(garbled.closed).toEqual({ code: 1000, reason: "eof" }));

    const gone = await open(server, path);
    await say(gone, ...HELLO);
    await vi.waitFor(() => expect(gone.bytes).toEqual(SCREEN));
    gone.broken = true;
    sockets[1]?.write(Buffer.of(7));
    await vi.waitFor(() => expect(gone.closed).toEqual({ code: 1000, reason: "eof" }));
  });

  it("is over when the console takes nothing more", async () => {
    const server = build();
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const deaf = new Duplex({ read: () => undefined, write: (_chunk, _encoding, done) => done(new Error("gone")) });
    vi.mocked(gui.dialConsole).mockResolvedValue(deaf);
    const socket = await open(server, path);
    await say(socket, ...HELLO);
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1000, reason: "eof" }));
  });

  it("does not wait for a console that will not hang up", async () => {
    const server = build();
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const rude = new Duplex({ read: () => undefined, write: (_chunk, _encoding, done) => done() });
    vi.mocked(gui.dialConsole).mockResolvedValue(rude);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const socket = await open(server, path);
    await say(socket, ...HELLO);
    const left = socket.leave();
    await vi.advanceTimersByTimeAsync(CONSOLE_CLOSE_TIMEOUT_MS - 1);
    expect([rude.writableEnded, rude.destroyed]).toEqual([true, false]);
    await vi.advanceTimersByTimeAsync(1);
    expect(rude.destroyed).toBe(true);
    await left;
  });

  it("is given up when the console stops reading", async () => {
    const server = build();
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    // Takes what it is given and never says that it has.
    const stuck = new Duplex({ read: () => undefined, write: () => undefined });
    vi.mocked(gui.dialConsole).mockResolvedValue(stuck);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const socket = await open(server, path);
    await say(socket, ...HELLO);
    await vi.advanceTimersByTimeAsync(CONSOLE_WRITE_TIMEOUT_MS - 1000);
    expect(socket.closed).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1000);
    expect(stuck.destroyed).toBe(true);
    expect(socket.closed).toEqual({ code: 1000, reason: "eof" });
  });
});

describe("a console that a browser does not get", () => {
  it.each([
    ["to a viewer", bearer("vera", ["viewer"], "acme"), "insufficient privileges"],
    ["on another's lease", bearer("rita", ["admin"], "acme"), "hijack lease not owned by caller"],
    ["to who may attach none", bearer("root", ["admin"], "acme", "session.control.hijack"), "insufficient privileges"],
  ])("is refused %s, with the reason", async (_what, who, reason) => {
    const { endpoint, sockets } = await listeningConsole();
    const server = build(endpoint);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`, who);
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1008, reason }));
    expect(sockets).toHaveLength(0);
  });

  it("is refused without a lease, and for a worker that is no session", async () => {
    const server = build();
    const none = await open(server, "/worker/s1/hijack/abc/gui/vnc?target_id=console");
    await vi.waitFor(() => expect(none.closed).toEqual({ code: 1008, reason: "invalid or expired hijack session" }));
    server.hub.registerWorker("ghost", { sendText: async () => undefined }, "hijack");
    await server.hub.lease.tryAcquireRest("ghost", {
      owner: "o",
      leaseSeconds: 60,
      hijackId: "abc",
      now: server.hub.monotonic(),
    });
    const ghost = await open(server, "/worker/ghost/hijack/abc/gui/vnc?target_id=console");
    await vi.waitFor(() => expect(ghost.closed).toEqual({ code: 1008, reason: "insufficient privileges" }));
  });

  it.each([
    ["is named", "", {}],
    ["is there", "?target_id=none", {}],
    ["speaks RFB", "?target_id=stub", {}],
    ["answers", "?target_id=console", {}],
    ["may be reached", "?target_id=console", { security: { block_private_connector_targets: true } }],
  ])("is told only to come back when none %s", async (_what, query, document) => {
    const server = build(undefined, document);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc${query}`);
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1013, reason: "upstream unavailable" }));
  });

  it("is no page's whose path is none", async () => {
    expect(await converse(build(), "/worker/a%20b/hijack/abc/gui/vnc", ROOT)).toBe(422);
    expect(await converse(build(), "/worker/s1/hijack/XYZ/gui/vnc", ROOT)).toBe(422);
  });
});
