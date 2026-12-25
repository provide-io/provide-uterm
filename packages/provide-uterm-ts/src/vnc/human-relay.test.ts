//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A console relayed to a browser.
 *
 * The corpus also records how large the reference's reads are and how long it
 * waits for its threads; a runtime that is handed what arrived, and has no
 * threads, has neither.
 */

import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  DEFAULT_UPDATE_DRIVE_INTERVAL_S,
  DRIVE_FBUR,
  DRIVE_HANDSHAKE_WAIT_S,
  type HumanRelayOptions,
  isShutdownRace,
  LEASE_CHECK_INTERVAL_S,
  RELEASE_WAIT_S,
  RfbProtocolError,
  runHumanRelay,
} from "./index.ts";

const golden = loadGolden<{
  default_update_drive_interval_s: number;
  drive_handshake_wait_s: number;
  drive_fbur: number[];
  unblock: { name: string; closed: boolean }[];
  pump_errors: { error: string; reraised: boolean }[];
}>("vncrelay_golden.json");

const HANDSHAKE = [...Buffer.from("RFB 003.008\n"), 1, 1];
const UPDATE = [3, 0, 0, 0, 0, 0, 0, 9, 0, 9];
const KEY = [4, 1, 0, 0, 0, 0, 0, 65];

const turn = (ms = 0): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));
const named = (name: string): Error => Object.assign(new Error("gone"), { name });

/** One end of the relay: what is pushed is read by it, and what it writes is kept. */
class Peer {
  readonly writes: Uint8Array[] = [];
  /** What a write fails with. */
  broken: Error | undefined;
  /** How long a write takes, in turns of the loop. */
  slow = false;
  readonly log: string[] = [];
  readonly #said: number[] = [];
  #end: { error?: Error } | undefined;
  #wake: () => void = () => undefined;

  say(...bytes: number[]): void {
    this.#said.push(...bytes);
    this.#wake();
  }

  hangUp(error?: Error): void {
    this.#end ??= error === undefined ? {} : { error };
    this.#wake();
  }

  async read(size: number): Promise<Uint8Array> {
    while (this.#said.length < size && this.#end === undefined) {
      await new Promise<void>((resolve) => {
        this.#wake = resolve;
      });
    }
    return Uint8Array.from(this.#said.splice(0, size));
  }

  async *[Symbol.asyncIterator](): AsyncGenerator<Uint8Array> {
    for (;;) {
      const [byte] = await this.read(1);
      if (byte === undefined) {
        if (this.#end?.error !== undefined) {
          throw this.#end.error;
        }
        return;
      }
      yield Uint8Array.of(byte, ...this.#said.splice(0));
    }
  }

  async write(data: Uint8Array): Promise<void> {
    if (this.broken !== undefined) {
      throw this.broken;
    }
    this.log.push("begin");
    if (this.slow) {
      await turn();
    }
    this.log.push("end");
    this.writes.push(Uint8Array.from(data));
  }

  /** Everything written, as bytes. */
  get written(): number[] {
    return this.writes.flatMap((chunk) => [...chunk]);
  }
}

let browser: Peer;
let upstream: Peer;
let closed: number;

beforeEach(() => {
  browser = new Peer();
  upstream = new Peer();
  closed = 0;
});

function relay(options: Partial<HumanRelayOptions> = {}): ReturnType<typeof runHumanRelay> {
  return runHumanRelay(
    {
      browserRead: browser,
      browserWrite: browser,
      upstreamRead: upstream,
      upstreamWrite: upstream,
      closeUpstream: () => {
        closed += 1;
        upstream.hangUp();
      },
    },
    {
      sessionId: "s",
      leaseId: "l",
      principalId: "p",
      principalRole: "operator",
      canInject: () => true,
      // What an owner does: it ends the browser's side too.
      onUpstreamEof: () => browser.hangUp(),
      ...options,
    },
  );
}

describe("what the relay moves", () => {
  it("takes the screen to the browser as it comes", async () => {
    // A live peer sends its version and then waits: the browser has to see it
    // before anything else arrives.
    const ended = relay();
    browser.say(...HANDSHAKE);
    upstream.say(1, 2);
    await vi.waitFor(() => expect(browser.written).toEqual([1, 2]));
    upstream.say(3);
    await vi.waitFor(() => expect(browser.written).toEqual([1, 2, 3]));
    browser.hangUp();
    expect(await ended).toEqual({ driven: 0, races: [] });
  });

  it("takes what the browser may send upstream, and nothing else", async () => {
    for (const [may, sent] of [
      // The key it held down is let go of at the end.
      [true, [...HANDSHAKE, ...KEY, ...UPDATE, 4, 0, ...KEY.slice(2)]],
      [false, [...HANDSHAKE, ...UPDATE]],
    ] as const) {
      browser = new Peer();
      upstream = new Peer();
      const ended = relay({ canInject: () => may });
      browser.say(...HANDSHAKE, ...KEY, ...UPDATE);
      browser.hangUp();
      await ended;
      expect(upstream.written).toEqual(sent);
    }
  });

  it("tells its owner that the console is gone once everything was delivered", async () => {
    let seen: number[] = [];
    browser.slow = true;
    browser.say(...HANDSHAKE);
    upstream.say(1, 2, 3);
    upstream.hangUp();
    await relay({
      onUpstreamEof: () => {
        seen = browser.written;
        browser.hangUp();
      },
    });
    expect(seen).toEqual([1, 2, 3]);
  });

  it("closes the console when the browser is gone, whether or not it said goodbye", async () => {
    browser.say(...HANDSHAKE);
    browser.hangUp();
    await relay();
    expect(closed).toBe(1);
    expect(golden.unblock.map((row) => row.closed)).toContain(true);
  });

  it("ends on input that is no RFB, with the console closed", async () => {
    browser.say(...HANDSHAKE, 99);
    await expect(relay()).rejects.toThrow(RfbProtocolError);
    expect(closed).toBe(1);
  });
});

describe("the update driver", () => {
  const drives = () => upstream.writes.filter((write) => write[1] === 1 && write.length === DRIVE_FBUR.length).length;

  it("asks as the reference asks", () => {
    expect([...DRIVE_FBUR]).toEqual(golden.drive_fbur);
    expect(DEFAULT_UPDATE_DRIVE_INTERVAL_S).toBe(golden.default_update_drive_interval_s);
    expect(DRIVE_HANDSHAKE_WAIT_S).toBe(golden.drive_handshake_wait_s);
  });

  it("waits for the client's first request, and then keeps asking", async () => {
    // The client's pixel format precedes that request: a console asked before
    // it would answer in its own, and the screen would have the wrong colours.
    const ended = relay({ driveUpdateIntervalS: 0.001 });
    browser.say(...HANDSHAKE);
    await turn(10);
    expect(drives()).toBe(0);
    browser.say(...UPDATE);
    await vi.waitFor(() => expect(drives()).toBeGreaterThan(2));
    browser.hangUp();
    expect((await ended).driven).toBe(drives());
    expect(upstream.written.slice(0, HANDSHAKE.length + UPDATE.length)).toEqual([...HANDSHAKE, ...UPDATE]);
  });

  it("writes nothing more once the relay has ended", async () => {
    const ended = relay({ driveUpdateIntervalS: 0.001 });
    browser.say(...HANDSHAKE, ...UPDATE);
    await vi.waitFor(() => expect(drives()).toBeGreaterThan(0));
    browser.hangUp();
    await ended;
    const before = drives();
    await turn(10);
    expect(drives()).toBe(before);
  });

  it.each([undefined, 0, -1])("does not run at all when it is not asked for: %s", async (driveUpdateIntervalS) => {
    const ended = relay({ driveUpdateIntervalS });
    browser.say(...HANDSHAKE, ...UPDATE);
    await turn(5);
    browser.hangUp();
    expect((await ended).driven).toBe(0);
    expect(drives()).toBe(0);
  });

  it("gives up on a client that never asks", async () => {
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
    const ended = relay({ driveUpdateIntervalS: 0.04 });
    browser.say(...HANDSHAKE);
    await vi.advanceTimersByTimeAsync(DRIVE_HANDSHAKE_WAIT_S * 1000);
    expect(vi.getTimerCount()).toBe(0);
    browser.say(...UPDATE);
    await vi.advanceTimersByTimeAsync(1000);
    browser.hangUp();
    expect((await ended).driven).toBe(0);
  });

  it("leaves no wait behind", async () => {
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
    const ended = relay({ driveUpdateIntervalS: 0.04 });
    browser.say(...HANDSHAKE);
    browser.hangUp();
    await ended;
    expect(vi.getTimerCount()).toBe(0);
  });

  it("stops at the first request that does not go through", async () => {
    const ended = relay({ driveUpdateIntervalS: 0.001 });
    browser.say(...HANDSHAKE, ...UPDATE);
    await vi.waitFor(() => expect(drives()).toBeGreaterThan(0));
    const gone = named("OSError");
    upstream.broken = gone;
    await turn(10);
    browser.hangUp();
    expect(await ended).toEqual({ driven: drives(), races: [gone] });
  });

  it("never splits a message of the browser's, nor has one of its own split", async () => {
    upstream.slow = true;
    const ended = relay({ driveUpdateIntervalS: 0.0001 });
    browser.say(...HANDSHAKE, ...UPDATE);
    for (let sent = 0; sent < 20; sent += 1) {
      browser.say(...KEY);
      await turn();
    }
    await vi.waitFor(() => expect(drives()).toBeGreaterThan(2));
    browser.hangUp();
    await ended;
    expect(upstream.log.join(" ").replaceAll("begin end", "").trim()).toBe("");
  });
});

describe("a console that goes away", () => {
  it.each(golden.pump_errors)("with $error", async ({ error, reraised }) => {
    const gone = named(error);
    browser.say(...HANDSHAKE);
    upstream.say(1);
    upstream.hangUp(gone);
    const ended = relay();
    await (reraised ? expect(ended).rejects.toBe(gone) : expect(ended).resolves.toEqual({ driven: 0, races: [gone] }));
    expect(browser.written).toEqual([1]);
  });

  it("is told from a mistake in the program", () => {
    expect(isShutdownRace(Object.assign(new Error("reset"), { code: "ECONNRESET" }))).toBe(true);
    for (const fault of [new TypeError("x"), new Error("x"), "x", null, undefined]) {
      expect(isShutdownRace(fault)).toBe(false);
    }
  });
});

describe("what the browser holds down when it may type no more", () => {
  const CTRL = [0, 0, 0xff, 0xe3];
  const SHIFT = [0, 0, 0xff, 0xe1];
  const key = (down: number, keysym: number[]) => [4, down, 0, 0, ...keysym];
  const pointer = (buttons: number, x: number) => [5, buttons, 0, x, 0, 9];
  const RELEASED = [...pointer(0, 9), ...key(0, SHIFT), ...key(0, CTRL)];
  /** Both keys and a button, of which the button moved; a third key came up again. */
  const HELD = [
    ...key(1, CTRL),
    ...key(1, SHIFT),
    ...key(1, [0, 0, 0, 65]),
    ...key(0, [0, 0, 0, 65]),
    ...pointer(1, 3),
    ...pointer(1, 9),
  ];

  it("is let go of when the lease ends, buttons first, and only once", async () => {
    let may = true;
    const ended = relay({ canInject: () => may });
    browser.say(...HANDSHAKE, ...HELD);
    await vi.waitFor(() => expect(upstream.written).toEqual([...HANDSHAKE, ...HELD]));
    may = false;
    await vi.waitFor(() => expect(upstream.written).toEqual([...HANDSHAKE, ...HELD, ...RELEASED]));
    // What the browser lets go of now is no longer its to let go of.
    browser.say(...key(0, CTRL), ...pointer(0, 4));
    browser.hangUp();
    await ended;
    expect(upstream.written).toEqual([...HANDSHAKE, ...HELD, ...RELEASED]);
  });

  it("is let go of whatever came before it", async () => {
    const PASTE = [6, 0, 0, 0, 0, 0, 0, 1, 120];
    let may = true;
    const ended = relay({ canInject: () => may });
    const typed = [...PASTE, ...key(1, CTRL), ...key(0, CTRL)];
    browser.say(...HANDSHAKE, ...typed);
    await turn(LEASE_CHECK_INTERVAL_S * 1000 * 2);
    browser.say(...key(1, CTRL));
    await vi.waitFor(() => expect(upstream.written).toEqual([...HANDSHAKE, ...typed, ...key(1, CTRL)]));
    may = false;
    await vi.waitFor(() =>
      expect(upstream.written).toEqual([...HANDSHAKE, ...typed, ...key(1, CTRL), ...key(0, CTRL)]),
    );
    browser.hangUp();
    await ended;
  });

  it.each([
    ["the browser leaves", () => browser.hangUp()],
    ["what it says is no RFB", () => browser.say(99)],
    [
      "the browser takes nothing more",
      () => {
        browser.broken = named("OSError");
        upstream.say(1, 2);
      },
    ],
  ])("is let go of when %s, before the console is closed", async (_when, end) => {
    const ended = relay().catch(() => undefined);
    browser.say(...HANDSHAKE, ...HELD);
    await vi.waitFor(() => expect(upstream.written).toEqual([...HANDSHAKE, ...HELD]));
    let atClose: number[] = [];
    upstream.hangUp = () => {
      atClose = upstream.written;
      Peer.prototype.hangUp.call(upstream);
    };
    end();
    await ended;
    expect(atClose).toEqual([...HANDSHAKE, ...HELD, ...RELEASED]);
  });

  it("is nothing when all came up again", async () => {
    const typed = [...key(1, CTRL), ...key(0, CTRL), ...pointer(1, 3), ...pointer(0, 5)];
    browser.say(...HANDSHAKE, ...typed);
    browser.hangUp();
    await relay();
    expect(upstream.written).toEqual([...HANDSHAKE, ...typed]);
  });

  it("does not keep a relay from ending whose console takes nothing", async () => {
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
    const ended = relay();
    browser.say(...HANDSHAKE, ...key(1, CTRL));
    await vi.advanceTimersByTimeAsync(1);
    upstream.write = () => new Promise(() => undefined);
    browser.hangUp();
    await vi.advanceTimersByTimeAsync(RELEASE_WAIT_S * 1000);
    expect(await ended).toEqual({ driven: 0, races: [] });
    expect(vi.getTimerCount()).toBe(0);
  });

  it("is given up for a console that is gone", async () => {
    const gone = named("OSError");
    let may = true;
    const ended = relay({ canInject: () => may });
    browser.say(...HANDSHAKE, ...key(1, CTRL));
    await vi.waitFor(() => expect(upstream.written).toHaveLength(HANDSHAKE.length + 8));
    upstream.broken = gone;
    may = false;
    await turn(LEASE_CHECK_INTERVAL_S * 1000 * 3);
    browser.hangUp();
    expect(await ended).toEqual({ driven: 0, races: [gone] });
  });
});
