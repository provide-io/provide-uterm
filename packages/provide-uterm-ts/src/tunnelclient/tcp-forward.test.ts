//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A local port on a tunnel: whose turn it is, and what is for whom. */

import { once } from "node:events";
import { type AddressInfo, connect, createServer, type Socket } from "node:net";
import { Duplex } from "node:stream";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { type ServedTunnel, tunnelServer } from "../testing/tunnel-server.ts";
import { CHANNEL_TCP, FLAG_EOF } from "../tunnel/index.ts";
import { connectTunnelSocket } from "./node-socket.ts";
import { DEFAULT_FORWARD_LIMITS, type ForwardLimits, TcpForward } from "./tcp-forward.ts";

/** A forward, its tunnel's far end, and a way to connect to it. */
async function forwarded(limits?: ForwardLimits) {
  const server = await tunnelServer();
  const tunnel = await connectTunnelSocket(server.url.replace("http", "ws"), {}, new AbortController().signal);
  const forward = new TcpForward(tunnel, limits);
  const near: Socket[] = [];
  const local = createServer({ allowHalfOpen: true, pauseOnConnect: true }, (socket) => {
    near.push(socket);
    forward.add(socket);
  }).listen(0, "127.0.0.1");
  await once(local, "listening");
  const running = forward.run(80, () => undefined);
  onTestFinished(async () => {
    await tunnel.close();
    await running;
    local.close();
  });
  const far = await server.tunnel();
  const dial = async () => {
    const before = near.length;
    const socket = connect({ port: (local.address() as AddressInfo).port, host: "127.0.0.1", allowHalfOpen: true });
    socket.on("error", () => undefined);
    onTestFinished(() => void socket.destroy());
    await vi.waitFor(() => expect(near.length).toBe(before + 1));
    let seen = "";
    socket.on("data", (data) => {
      seen += data;
    });
    return { socket, seen: () => seen, near: near.at(-1) as Socket };
  };
  return { far, dial, tunnel, forward };
}

const said = (far: ServedTunnel) => far.text(CHANNEL_TCP);
/** How often it was said that a connection has said its last. */
const lasts = (far: ServedTunnel) => far.frames.filter(({ flags }) => flags === FLAG_EOF).length;

describe("connections of a forwarded port", () => {
  it("have their turns, and get nothing that was for another", async () => {
    const { far, dial } = await forwarded();
    const first = await dial();
    first.socket.write("1");
    await vi.waitFor(() => expect(said(far)).toBe("1"));
    const second = await dial();
    second.socket.write("2");
    far.say(CHANNEL_TCP, "for the first");
    await vi.waitFor(() => expect(first.seen()).toBe("for the first"));
    expect(said(far)).toBe("1");
    far.say(CHANNEL_TCP, "", FLAG_EOF);
    await vi.waitFor(() => expect(said(far)).toBe("12"));
    // What the far end has ended says nothing any more.
    first.socket.write("late");
    far.say(CHANNEL_TCP, "for the second");
    await vi.waitFor(() => expect(second.seen()).toBe("for the second"));
    expect(first.seen()).toBe("for the first");
    expect(said(far)).toBe("12");
    second.socket.end();
    await vi.waitFor(() => expect(lasts(far)).toBe(1));
    far.say(CHANNEL_TCP, "", FLAG_EOF);
    await once(second.socket, "end");

    // Nobody is there.
    far.say(CHANNEL_TCP, "late as well");
    await new Promise((resolve) => setTimeout(resolve, 50));
    const third = await dial();
    third.socket.write("3");
    await vi.waitFor(() => expect(said(far)).toBe("123"));
    expect(third.seen()).toBe("");
  });

  it("are given up when the far end is silent after their last word", async () => {
    const { far, dial } = await forwarded({ ...DEFAULT_FORWARD_LIMITS, lingerMs: 300 });
    const first = await dial();
    const ended = once(first.socket, "close");
    first.socket.end("1");
    await vi.waitFor(() => expect(lasts(far)).toBe(1));
    // Each word is a reason to wait for another.
    for (let index = 0; index < 4; index += 1) {
      await new Promise((resolve) => setTimeout(resolve, 150));
      far.say(CHANNEL_TCP, "x");
    }
    await ended;
    expect(first.seen()).toBe("xxxx");
    const second = await dial();
    second.socket.write("2");
    await vi.waitFor(() => expect(said(far)).toBe("12"));
  });

  it("may break, or be gone before their turn", async () => {
    const { far, dial } = await forwarded();
    const first = await dial();
    const second = await dial();
    second.near.destroy();
    first.socket.resetAndDestroy();
    await vi.waitFor(() => expect(lasts(far)).toBe(2));
    const third = await dial();
    third.socket.write("3");
    await vi.waitFor(() => expect(said(far)).toBe("3"));
  });

  it("have the far end wait when they read slowly, for so long", async () => {
    const { far, dial } = await forwarded({ ...DEFAULT_FORWARD_LIMITS, writeTimeoutMs: 300 });
    const quick = await dial();
    for (let index = 0; index < 40; index += 1) {
      far.say(CHANNEL_TCP, "x".repeat(500_000));
    }
    await vi.waitFor(() => expect(quick.seen().length).toBe(20_000_000), 5000);
    far.say(CHANNEL_TCP, "", FLAG_EOF);
    await once(quick.socket, "end");

    const stuck = await dial();
    stuck.socket.pause();
    const gone = once(stuck.near, "close");
    for (let index = 0; index < 40; index += 1) {
      far.say(CHANNEL_TCP, "x".repeat(500_000));
    }
    await gone;

    const last = await dial();
    last.socket.write("on");
    await vi.waitFor(() => expect(said(far)).toBe("on"));
  });

  it("are not waited for when they do not take what is left", async () => {
    const { far, dial, forward } = await forwarded({ ...DEFAULT_FORWARD_LIMITS, writeTimeoutMs: 300 });
    const stuck = new Duplex({ read: () => undefined, write: () => undefined });
    forward.add(Object.assign(stuck, { destroySoon: () => stuck.end() }) as unknown as Socket);
    stuck.push("1");
    await vi.waitFor(() => expect(said(far)).toBe("1"));
    const second = await dial();
    second.socket.write("2");
    const gone = once(stuck, "close");
    far.say(CHANNEL_TCP, "x");
    far.say(CHANNEL_TCP, "", FLAG_EOF);
    await vi.waitFor(() => expect(said(far)).toBe("12"));
    // It has had its turn.
    stuck.push("late");
    await gone;
    expect(said(far)).toBe("12");
  });

  it("end with the tunnel, those that wait and those that come later too", async () => {
    const { far, dial } = await forwarded();
    const sockets = [await dial(), await dial()];
    far.ws.terminate();
    await Promise.all(sockets.map(({ near }) => once(near, "close")));
    const late = await dial();
    await vi.waitFor(() => expect(late.near.destroyed).toBe(true));
  });
});
