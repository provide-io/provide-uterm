//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a session shows when somebody types after the other end has said its last words and gone. */

import { afterEach, describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { LAST_OUTPUT_MS } from "./base.ts";
import {
  type SessionConnector,
  SshReadTimeout,
  SshSessionConnector,
  TelnetSessionConnector,
  WebSocketSessionConnector,
  type WorkerMessage,
  WsReadTimeout,
} from "./index.ts";

/** What a write that finds the other end gone hands out, and how the session is after it. */
interface FailedWrite {
  name: string;
  left: string[];
  messages: WorkerMessage[];
  analysis: string;
  connected: boolean;
  typed_after: WorkerMessage[];
  polled_after: WorkerMessage[];
}

interface Golden {
  fixed_ts: number;
  failed_writes: FailedWrite[];
}

const GONE = async () => {
  throw new Error("gone");
};
const done = async () => undefined;
const latin1 = (text: string) => new Uint8Array(Buffer.from(text, "latin1"));

/** Reads what is left, and then what `end` says. */
function reads<T>(left: readonly T[], end: () => T): () => Promise<T> {
  const waiting = [...left];
  return async () => waiting.shift() ?? end();
}

const ends = (): never => {
  throw new Error("closed");
};

/** Nothing comes, for as long as a read waits. */
function silence(): void {
  vi.advanceTimersByTime(100);
}

type Make = (
  golden: Golden,
  left: readonly string[],
  silent?: boolean,
) => { connector: SessionConnector; closed: () => number };

const telnet: Make = (golden, left, silent = false) => {
  const disconnect = vi.fn(done);
  const transport = {
    connect: done,
    disconnect,
    peerIp: () => undefined,
    receive: reads(left.map(latin1), () => {
      if (silent) {
        silence();
        return new Uint8Array();
      }
      return ends();
    }),
    send: GONE,
  };
  const connector = new TelnetSessionConnector("sess-1", "Demo Session", {}, { transport, now: () => golden.fixed_ts });
  return { connector, closed: () => disconnect.mock.calls.length };
};

const ssh: Make = (golden, left, silent = false) => {
  const closeConnection = vi.fn(done);
  const session = {
    read: reads(
      left.map((text) => ({ binary: true as const, data: latin1(text) })),
      () => {
        if (silent) {
          silence();
          throw new SshReadTimeout();
        }
        return ends();
      },
    ),
    write: GONE,
    writeEof: done,
    closeProcess: done,
    closeConnection,
    peerIp: () => undefined,
  };
  const connector = new SshSessionConnector(
    "sess-1",
    "Demo Session",
    { known_hosts: "/etc/ssh/known_hosts" },
    { connect: async () => session, now: () => golden.fixed_ts },
  );
  return { connector, closed: () => closeConnection.mock.calls.length };
};

const websocket: Make = (golden, left, silent = false) => {
  const close = vi.fn(done);
  const socket = {
    receive: reads(
      left.map((data) => ({ binary: false as const, data })),
      () => {
        if (silent) {
          silence();
          throw new WsReadTimeout();
        }
        return ends();
      },
    ),
    send: GONE,
    close,
    peerIp: () => undefined,
  };
  const connector = new WebSocketSessionConnector(
    "sess-1",
    "Demo Session",
    { url: "wss://feed.example/session" },
    { connect: async () => socket, now: () => golden.fixed_ts },
  );
  return { connector, closed: () => close.mock.calls.length };
};

afterEach(() => {
  vi.useRealTimers();
});

describe.each([
  ["telnet", "telnetconnector_golden.json", telnet],
  ["ssh", "sshconnector_golden.json", ssh],
  ["websocket", "wsconnector_golden.json", websocket],
] as const)("typing into a %s session whose other end has gone", (_kind, corpus, make) => {
  const golden = loadGolden<Golden>(corpus);

  it.each(golden.failed_writes)("$name", async (record) => {
    const { connector } = make(golden, record.left);
    await connector.start();
    expect(await connector.handleInput("x")).toEqual(record.messages);
    expect(await connector.getAnalysis()).toBe(record.analysis);
    expect(connector.isConnected()).toBe(record.connected);
    expect(await connector.handleInput("y")).toEqual(record.typed_after);
    expect(await connector.pollMessages()).toEqual(record.polled_after);
  });

  it("gives up one that is silent and does not end", async () => {
    vi.useFakeTimers({ toFake: ["performance"] });
    const { connector, closed } = make(golden, [], true);
    await connector.start();
    const begun = performance.now();
    expect((await connector.handleInput("x")).map(({ type }) => type)).toEqual(["snapshot"]);
    expect(performance.now() - begun).toBe(LAST_OUTPUT_MS);
    expect(connector.isConnected()).toBe(false);
    // Whoever lets go of the session still lets go of what it held.
    await connector.stop();
    expect(closed()).toBe(1);
  });
});
