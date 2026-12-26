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
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { litevirtHost } from "../testing/litevirt.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, bearer, converse, serve } from "../testing/served.ts";
import { as, sharing } from "../testing/sharing.ts";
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
const KEY_UP = [4, 0, ...KEY.slice(2)];
const SHIFT = [4, 1, 0, 0, 0, 0, 0xff, 0xe1];
const SHIFT_UP = [4, 0, ...SHIFT.slice(2)];
const CLICK_UP = [5, 0, ...CLICK.slice(2)];
const MOVED = [5, 1, 0, 20, 0, 30];
const MOVED_UP = [5, 0, ...MOVED.slice(2)];
const UPDATE = [3, 0, 0, 0, 0, 0, 0, 8, 0, 4];

const log = recording();
/** What the log says of consoles since this was last asked. */
const logged = () =>
  log.lines
    .splice(0)
    .flatMap(({ level, event, fields }) => (event.startsWith("gui_vnc") ? [[level, event, fields]] : []));

afterEach(() => {
  logged();
  vi.useRealTimers();
  vi.mocked(gui.dialConsole).mockReset();
});

function build(endpoint = "127.0.0.1:1", document: Record<string, unknown> = {}): BootstrappedServer {
  const settings = {
    graphical_targets: [
      { target_id: "console", tenant_id: "acme", protocol: "rfb", target_address: endpoint },
      { target_id: "stub", tenant_id: "acme", protocol: "memory" },
    ],
    ...document,
  };
  return serve([{ session_id: "s1", tenant_id: "acme", input_mode: "hijack" }], settings, { logger: log.logger });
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

  it("is that of a litevirt host's machine as well", async () => {
    const { endpoint, calls } = await litevirtHost((call) => call.accept().say(Buffer.from(SCREEN)));
    const config = { vm_name: "vm1", insecure_no_tls: true };
    const server = build("127.0.0.1:1", {
      graphical_targets: [
        { target_id: "console", tenant_id: "acme", protocol: "litevirt", target_address: endpoint, config },
      ],
    });
    const lease = await takenOver(server, ROOT);
    const socket = await open(server, `${lease}/gui/vnc?target_id=console`);
    await vi.waitFor(() => expect(socket.bytes).toEqual(SCREEN));
    await say(socket, ...HELLO, ...KEY);
    const heard = () => typed([...Buffer.concat(calls[0]?.heard ?? [])]);
    await vi.waitFor(() => expect(heard()).toBe(text(...HELLO, ...KEY)));
    await socket.leave();
    // What was held down is let go, and then the call is over.
    await vi.waitFor(() => expect(heard()).toBe(text(...HELLO, ...KEY, ...KEY_UP)));
    await vi.waitFor(() => expect(calls[0]?.hasEnded).toBe(true));
  });

  const leaseOf = ({ hub }: BootstrappedServer) => must(hub.registry.get("s1")?.hijackSession, "the lease");

  const ENDINGS: [string, (server: BootstrappedServer) => unknown][] = [
    ["is released", ({ hub }) => hub.forceReleaseHijack("s1")],
    ["has expired", (server) => Object.assign(leaseOf(server), { leaseExpiresAt: server.hub.monotonic() })],
    ["is another's", (server) => Object.assign(leaseOf(server), { hijackId: "another" })],
    ["went with its worker", ({ hub }) => hub.registry.discard("s1")],
  ];

  /** A page with the lease, on a console that shows nothing new. */
  async function held(...bytes: number[]) {
    const { endpoint, heard, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`);
    await say(socket, ...HELLO, ...bytes);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...bytes)));
    return { server, socket, heard, console: must(sockets[0], "the console's socket") };
  }

  it("ends with the right to it, and lets go of what was held down", async () => {
    const { endpoint, heard } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint, { auth: { ...JWT_AUTH, api_keys_enabled: true } });
    const { body: made } = await ask(server, "POST", "/api/keys", { name: "k", scopes: ["admin"] }, ROOT);
    const program = { "x-api-key": made.key };
    const socket = await open(server, `${await takenOver(server, program)}/gui/vnc?target_id=console`, program);
    await say(socket, ...HELLO, ...KEY);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...KEY)));
    expect((await ask(server, "DELETE", `/api/keys/${made.key_id}`, undefined, ROOT)).status).toBe(200);
    const closed = { code: 4403, reason: "your access to this session has changed" };
    await vi.waitFor(() => expect(socket.closed).toEqual(closed));
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...KEY, ...KEY_UP)));
    await socket.leave();
  });

  it.each(ENDINGS)("has let go of what was held down once the lease %s", async (_what, end) => {
    const { server, socket, heard } = await held(...KEY, ...SHIFT, ...KEY, ...CLICK, ...MOVED);
    await end(server);
    const sent = [...HELLO, ...KEY, ...SHIFT, ...KEY, ...CLICK, ...MOVED, ...SHIFT_UP, ...KEY_UP, ...MOVED_UP];
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...sent)), { timeout: 500 });
    // The holder's own release comes too late.
    await say(socket, ...KEY_UP, ...CLICK_UP, ...UPDATE);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...sent, ...UPDATE)));
    await socket.leave();
  });

  it("has let go of it when the page is closed, and is closed too, though its picture stands still", async () => {
    const { socket, heard, console } = await held(...KEY, ...CLICK);
    const ended = once(console, "close");
    await socket.leave();
    await ended;
    expect(typed(heard)).toBe(text(...HELLO, ...KEY, ...CLICK, ...KEY_UP, ...CLICK_UP));
    expect(socket.closed).toEqual({ code: 1000, reason: "eof" });
    expect(logged()).toEqual([]);
  });

  it.each([false, true])("hears that it was let go though it is still drawing, page gone: %s", async (gone) => {
    const { socket, heard, console } = await held(...KEY);
    const failed = vi.fn();
    console.on("error", failed);
    const drawing = setInterval(() => console.write(Buffer.alloc(65_536)), 0);
    const ended = new Promise((resolve) => console.once("close", resolve));
    await vi.waitFor(() => expect(socket.bytes.length).toBeGreaterThan(1e6));
    // What is sent to it fails from now on.
    socket.broken = gone;
    await new Promise((resolve) => setTimeout(resolve, gone ? 20 : 0));
    await socket.leave();
    await ended;
    clearInterval(drawing);
    expect(typed(heard)).toBe(text(...HELLO, ...KEY, ...KEY_UP));
    // Closed and not cut off, which could lose what was sent last.
    expect(failed).not.toHaveBeenCalled();
  });

  it("is cut off when it does not close too", async () => {
    const server = build();
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const still = new Duplex({ read: () => undefined, write: (_chunk, _encoding, done) => done() });
    vi.mocked(gui.dialConsole).mockResolvedValue(still);
    const socket = await open(server, path);
    await say(socket, ...HELLO);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const left = socket.leave();
    await vi.advanceTimersByTimeAsync(CONSOLE_CLOSE_TIMEOUT_MS - 1);
    expect([still.writableEnded, still.destroyed]).toEqual([true, false]);
    // It may still draw or fail, though nobody looks.
    for (let count = 0; count < 3; count += 1) {
      still.push("drawn");
      await vi.advanceTimersByTimeAsync(0);
      expect(still.readableLength).toBe(0);
    }
    expect(() => still.emit("error", new Error("reset"))).not.toThrow();
    await vi.advanceTimersByTimeAsync(1);
    expect(still.destroyed).toBe(true);
    await left;
  });

  it("leaves no timer behind when it closes", async () => {
    const server = build();
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const consoles = [false, true].map((isCut) => {
      const console = new Duplex({ read: () => undefined, write: (_chunk, _encoding, done) => done() });
      return { console, end: () => (isCut ? console.destroy() : console.push(null)) };
    });
    for (const { console, end } of consoles) {
      vi.mocked(gui.dialConsole).mockResolvedValue(console);
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      const before = vi.getTimerCount();
      const socket = await open(server, path);
      await say(socket, ...HELLO, ...KEY);
      end();
      await vi.waitFor(() => expect([console.destroyed, socket.closed?.code]).toEqual([true, 1000]));
      expect(vi.getTimerCount()).toBe(before);
      vi.useRealTimers();
    }
  });

  it.each(ENDINGS)("hears nothing more once the lease %s, and is still shown", async (_what, end) => {
    const { endpoint, heard, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const socket = await open(server, `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`);
    const input = [...KEY, ...KEY_UP, ...CLICK, ...CLICK_UP, ...PASTE];
    await say(socket, ...HELLO, ...input);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...input)));
    await end(server);
    await say(socket, ...input, ...UPDATE);
    await vi.waitFor(() => expect(typed(heard)).toBe(text(...HELLO, ...input, ...UPDATE)));
    sockets[0]?.write(Buffer.of(7));
    await vi.waitFor(() => expect(socket.bytes).toEqual([...SCREEN, 7]));
    await socket.leave();
  });

  it.each([
    ["operator", undefined, 1],
    ["viewer", { code: 1008, reason: "insufficient privileges" }, 0],
  ])("is had with a control link by an %s only who may have consoles", async (role, closed, dialled) => {
    const { endpoint, sockets } = await listeningConsole(Buffer.from(SCREEN));
    const target = { target_id: "console", tenant_id: "acme", protocol: "rfb", target_address: endpoint };
    const { server, links } = await sharing({ graphical_targets: [target] });
    const dave = { ...as("dave", role), "x-uterm-tenant": "acme", ...links.control };
    const { status, body } = await ask(server, "POST", "/worker/s1/hijack/acquire", {}, dave);
    expect(status).toBe(200);
    const socket = await open(server, `/worker/s1/hijack/${body.hijack_id}/gui/vnc?target_id=console`, dave);
    await vi.waitFor(() => expect([socket.closed, sockets.length]).toEqual([closed, dialled]));
    await socket.leave();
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
    expect(logged()).toEqual([["warn", "gui_vnc_text_frame_undecodable", { worker_id: "s1" }]]);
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

  it("is over when its session is deleted, and what was held down is let go", async () => {
    const { server, socket, heard, console } = await held(...KEY);
    const ended = once(console, "close");
    expect((await ask(server, "DELETE", "/api/sessions/s1", undefined, ROOT)).status).toBe(200);
    await ended;
    expect(socket.closed).toEqual({ code: 1000, reason: "session ended" });
    expect(typed(heard)).toBe(text(...HELLO, ...KEY, ...KEY_UP));
  });

  it("goes on when another session is deleted", async () => {
    const { server, socket } = await held(...KEY);
    const other = { session_id: "s2", connector_type: "shell", auto_start: false };
    expect((await ask(server, "POST", "/api/sessions", other, ROOT)).status).toBe(200);
    expect((await ask(server, "DELETE", "/api/sessions/s2", undefined, ROOT)).status).toBe(200);
    expect(socket.closed).toBeUndefined();
    await socket.leave();
  });

  it("is over with its session when another page of it was closed before", async () => {
    const { endpoint } = await listeningConsole(Buffer.from(SCREEN));
    const server = build(endpoint);
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const pages = [await open(server, path), await open(server, path)] as const;
    for (const page of pages) {
      await say(page, ...HELLO);
      await vi.waitFor(() => expect(page.bytes).toEqual(SCREEN));
    }
    await pages[0].leave();
    await ask(server, "DELETE", "/api/sessions/s1", undefined, ROOT);
    await vi.waitFor(() => expect(pages[1].closed).toEqual({ code: 1000, reason: "session ended" }));
    expect(pages[0].closed).toEqual({ code: 1000, reason: "eof" });
  });

  it("is over when its session is deleted while it is dialled", async () => {
    const server = build();
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const late = new Duplex({ read: () => undefined, write: (_chunk, _encoding, done) => done() });
    let answer = (_console: Duplex): void => undefined;
    vi.mocked(gui.dialConsole).mockReturnValue(
      new Promise((resolve) => {
        answer = resolve;
      }),
    );
    const socket = await open(server, path);
    await vi.waitFor(() => expect(gui.dialConsole).toHaveBeenCalled());
    await ask(server, "DELETE", "/api/sessions/s1", undefined, ROOT);
    expect(socket.closed).toEqual({ code: 1000, reason: "session ended" });
    answer(late);
    await vi.waitFor(() => expect(late.destroyed).toBe(true), { timeout: 2 * CONSOLE_CLOSE_TIMEOUT_MS });
    expect(late.writableLength).toBe(0);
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
    logged();
    sockets[1]?.write(Buffer.of(7));
    await vi.waitFor(() => expect(gone.closed).toEqual({ code: 1000, reason: "eof" }));
    // That is how most of them end.
    expect(logged()).toEqual([]);
  });

  it("is over when the console takes nothing more", async () => {
    const server = build();
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const deaf = new Duplex({ read: () => undefined, write: (_chunk, _encoding, done) => done(new Error("gone")) });
    vi.mocked(gui.dialConsole).mockResolvedValue(deaf);
    const socket = await open(server, path);
    await say(socket, ...HELLO);
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1000, reason: "eof" }));
    await socket.leave();
    expect(logged()).toEqual([["warn", "gui_vnc_relay_error", { worker_id: "s1", error: "gone" }]]);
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
    await socket.leave();
    const error = "the console has stopped reading";
    expect(logged()).toEqual([["warn", "gui_vnc_relay_error", { worker_id: "s1", error }]]);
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
    expect(logged()).toEqual([["info", "gui_vnc_denied", { worker_id: "s1", reason }]]);
  });

  it.each([
    ["graphical.session.attach", "session.control.hijack"],
    ["session.control.hijack", "graphical.session.attach"],
  ])("is refused to who has %s and not %s, before anything is dialled", async (has) => {
    const { endpoint, sockets } = await listeningConsole();
    const server = build(endpoint);
    const path = `${await takenOver(server, ROOT)}/gui/vnc?target_id=console`;
    const socket = await open(server, path, bearer("root", ["admin"], "acme", has));
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1008, reason: "insufficient privileges" }));
    expect(sockets).toHaveLength(0);
  });

  it("is refused to its owner who is no admin, who may not take the session over either", async () => {
    const { endpoint, sockets } = await listeningConsole();
    const server = build(endpoint, {
      sessions: [{ session_id: "s1", tenant_id: "acme", owner: "olga", input_mode: "hijack" }],
    });
    await takenOver(server, ROOT);
    must(server.hub.registry.get("s1")?.hijackSession, "the lease").acquiredBy = "acme/olga";
    const lease = `/worker/s1/hijack/${server.hub.registry.get("s1")?.hijackSession?.hijackId}`;
    const socket = await open(server, `${lease}/gui/vnc?target_id=console`, bearer("olga", ["operator"], "acme"));
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1008, reason: "insufficient privileges" }));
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
    const target_id = query === "" ? null : query.slice("?target_id=".length);
    const why = { worker_id: "s1", target_id, error: expect.stringMatching(/./) };
    expect(logged()).toEqual([["warn", "gui_vnc_upstream_unavailable", why]]);
  });

  it("is no page's whose path is none", async () => {
    for (const path of ["/worker/a%20b/hijack/abc/gui/vnc", "/worker/s1/hijack/XYZ/gui/vnc"]) {
      const answer = await build().app.upgrade(new Request(`http://127.0.0.1${path}`, { headers: ROOT }));
      expect(answer).toBeInstanceOf(Response);
      const { status } = answer as Response;
      expect([status, await (answer as Response).json()]).toEqual([422, { detail: "invalid route path parameters" }]);
    }
  });
});
