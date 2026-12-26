//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Attaching takes so long and no longer, whichever part of it does not go on. */

import { createServer, type Socket } from "node:net";
import { Duplex } from "node:stream";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { makeGraphicalTarget } from "../graphical/index.ts";
import { recording } from "../testing/recording-logger.ts";
import { ATTACH_HANDSHAKE_FAILED, ATTACH_TIMEOUT_S, type GraphicalSession, type GuiDeps, guiAttach } from "./index.ts";

/** 8 by 4 pixels, and no name. */
const SIZE = Buffer.alloc(24);
SIZE.writeUInt16BE(8, 0);
SIZE.writeUInt16BE(4, 2);

const LATE = { status: 502, body: { error: ATTACH_HANDSHAKE_FAILED } };

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
});
afterEach(() => {
  vi.useRealTimers();
});

/** A console that takes the connection and says `greeting`. */
function console(greeting = ""): Duplex {
  const stream = new Duplex({ read: () => undefined, write: (_chunk, _encoding, done) => done() });
  stream.push(greeting);
  return stream;
}

/** Attach to a console that is reached as `ways` say. */
function attaching(ways: Partial<GuiDeps>, target = {}) {
  const consoles = new Map<string, GraphicalSession>();
  const { logger, events } = recording();
  const config = { targetId: "t", tenantId: "acme", protocol: "rfb", endpoint: "console:5900", width: 8, height: 4 };
  let answer: unknown;
  const deps: GuiDeps = {
    hub: { getRestSession: async () => null },
    consoles,
    authz: { hasCapability: async () => true },
    targets: { get: () => makeGraphicalTarget({ ...config, ...target }) },
    resolve: async () => ["192.0.2.1", "192.0.2.2"],
    logger,
    ...ways,
  };
  const request = { principal: { tenantId: "acme", subjectId: "alice" }, body: { target_id: "t" } };
  const done = guiAttach(deps, request, "w1").then((given) => {
    answer = given;
  });
  return { consoles, events, done, answer: () => answer };
}

const pass = (seconds: number) => vi.advanceTimersByTimeAsync(seconds * 1000);

describe("a console that is not ready in time", () => {
  it("is let go when it takes the connection later, and no other address is dialled", async () => {
    const late = console();
    let accept: (stream: Duplex) => void = () => undefined;
    const connect = vi.fn(
      () =>
        new Promise<Duplex>((resolve) => {
          accept = resolve;
        }),
    );
    const { answer, events } = attaching({ connect });
    await pass(ATTACH_TIMEOUT_S);
    expect(answer()).toEqual(LATE);
    expect(events("gui_attach_timed_out")).toEqual([{ target: "t" }]);
    accept(late);
    await vi.waitFor(() => expect(late.destroyed).toBe(true));
    await vi.waitFor(() => expect(events("gui_attach_rfb_failed")).toHaveLength(1));
    expect(connect).toHaveBeenCalledOnce();
  });

  it("is tried at no further address once the first has used up the time", async () => {
    let refuse: (error: Error) => void = () => undefined;
    const connect = vi.fn(
      () =>
        new Promise<Duplex>((_resolve, reject) => {
          refuse = reject;
        }),
    );
    const { events } = attaching({ connect });
    await pass(ATTACH_TIMEOUT_S);
    refuse(new Error("refused"));
    await vi.waitFor(() =>
      expect(events("gui_attach_rfb_failed")).toEqual([{ target: "t", error: "the console was not ready in time" }]),
    );
    expect(connect).toHaveBeenCalledOnce();
  });

  it("has what the lookup left of the time, and not its own", async () => {
    const stream = console("RFB 003.008\n");
    const resolve = async () => {
      await new Promise((over) => setTimeout(over, 4000));
      return ["192.0.2.1"];
    };
    const { answer } = attaching({ resolve, connect: async () => stream });
    await pass(ATTACH_TIMEOUT_S - 0.001);
    expect([answer(), stream.destroyed]).toEqual([undefined, false]);
    await pass(0.001);
    expect([answer(), stream.destroyed]).toEqual([LATE, true]);
  });

  it("is hung up on when it is a real one", async () => {
    const callers: Socket[] = [];
    const silent = createServer((socket) => void callers.push(socket));
    await new Promise<void>((listening) => silent.listen(0, "127.0.0.1", listening));
    onTestFinished(() => void silent.close());
    const { port } = silent.address() as { port: number };
    const { done, answer } = attaching({ resolve: async () => ["127.0.0.1"] }, { endpoint: `console:${port}` });
    await vi.waitFor(() => expect(callers).toHaveLength(1));
    const hungUp = new Promise((resolve) => callers[0]?.once("close", resolve).resume());
    await pass(ATTACH_TIMEOUT_S);
    await done;
    expect(answer()).toEqual(LATE);
    await hungUp;
  });
});

describe("a console that is ready in time", () => {
  it("stays, however long after", async () => {
    const stream = console();
    stream.push(Buffer.concat([Buffer.from("RFB 003.008\n"), Buffer.from([1, 1, 0, 0, 0, 0]), SIZE]));
    const { done, consoles, events } = attaching({ connect: async () => stream });
    await done;
    expect(vi.getTimerCount()).toBe(0);
    await pass(2 * ATTACH_TIMEOUT_S);
    expect([consoles.size, stream.destroyed, events("gui_attach_timed_out")]).toEqual([1, false, []]);
    consoles.get("w1")?.close?.();
  });
});
