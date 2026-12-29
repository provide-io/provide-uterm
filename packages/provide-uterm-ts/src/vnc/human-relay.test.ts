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

import { getEventListeners } from "node:events";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  DEFAULT_UPDATE_DRIVE_INTERVAL_S,
  DRIVE_FBUR,
  DRIVE_HANDSHAKE_WAIT_S,
  type HumanRelayOptions,
  isShutdownRace,
  LET_GO_WAIT_S,
  LET_GO_WITHIN_S,
  type RelayStreams,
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
const KEY_UP = [4, 0, ...KEY.slice(2)];
const DRAG = [5, 1, 0, 2, 0, 3];
const DROP = [5, 0, ...DRAG.slice(2)];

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

const ASKED: HumanRelayOptions = {
  sessionId: "s",
  leaseId: "l",
  principalId: "p",
  principalRole: "operator",
  canInject: () => true,
  // What an owner does: it ends the browser's side too.
  onUpstreamEof: () => browser.hangUp(),
};
const streams = (): RelayStreams => ({
  browserRead: browser,
  browserWrite: browser,
  upstreamRead: upstream,
  upstreamWrite: upstream,
  closeUpstream: () => {
    closed += 1;
    upstream.hangUp();
  },
});
const relay = (options: Partial<HumanRelayOptions> = {}) => runHumanRelay(streams(), { ...ASKED, ...options });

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
      [true, [...HANDSHAKE, ...KEY, ...UPDATE, ...KEY_UP]],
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

  it("needs nobody who wants to know that the console is gone", async () => {
    const { onUpstreamEof: _, ...asked } = { ...ASKED };
    const ended = runHumanRelay(streams(), asked);
    browser.say(...HANDSHAKE);
    upstream.hangUp();
    await turn();
    browser.hangUp();
    await expect(ended).resolves.toEqual({ driven: 0, races: [] });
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
    // The one that looks after what is held down.
    expect(vi.getTimerCount()).toBe(1);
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

  it("waits no longer once the relay has ended, whatever it was doing", async () => {
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
    const listening = vi.spyOn(AbortSignal.prototype, "addEventListener");
    onTestFinished(() => listening.mockRestore());
    const ended = relay({ driveUpdateIntervalS: 60 });
    let written = (): void => undefined;
    browser.say(...HANDSHAKE);
    await vi.advanceTimersByTimeAsync(0);
    const write = vi.spyOn(upstream, "write").mockImplementation(async (data) => {
      upstream.writes.push(data);
      if (drives() === 1) {
        await new Promise<void>((resolve) => {
          written = resolve;
        });
      }
    });
    browser.say(...UPDATE);
    await vi.waitFor(() => expect(drives()).toBe(1));
    browser.hangUp();
    await vi.advanceTimersByTimeAsync(LET_GO_WAIT_S * 1000);
    written();
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBe(0);
    await ended;
    write.mockRestore();
    // Each wait lets go of the relay's end, which many of them wait for.
    const signals = new Set(listening.mock.contexts as AbortSignal[]);
    expect(signals.size).toBeGreaterThan(0);
    expect([...signals].flatMap((signal) => getEventListeners(signal, "abort"))).toEqual([]);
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

describe("what a client holds down", () => {
  let may: boolean;
  beforeEach(() => {
    may = true;
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
  });
  const news = () => upstream.writes.splice(0).flatMap((write) => [...write]);

  it("is let go once, and only when it may type no more", async () => {
    const ended = relay({ canInject: () => may });
    browser.say(...HANDSHAKE, ...KEY, ...DRAG);
    await vi.advanceTimersByTimeAsync(1000);
    expect(news()).toEqual([...HANDSHAKE, ...KEY, ...DRAG]);
    may = false;
    await vi.advanceTimersByTimeAsync(LET_GO_WITHIN_S * 1000);
    expect(news()).toEqual([...KEY_UP, ...DROP]);
    await vi.advanceTimersByTimeAsync(1000);
    browser.hangUp();
    await ended;
    expect(news()).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("is nothing that it has let go of itself, nor anything else it sent", async () => {
    // As long as a key's message, and as a pointer's.
    const encodings = [2, 0, 0, 1, 0, 0, 0, 5];
    const paste = [6, 0, 0, 0, 0, 0, 0, 1, 1];
    const input = [...KEY, ...DRAG, ...KEY_UP, ...DROP, ...encodings, ...paste];
    const ended = relay({ canInject: () => may });
    browser.say(...HANDSHAKE, ...input);
    browser.hangUp();
    await ended;
    expect(news()).toEqual([...HANDSHAKE, ...input]);
  });

  it("does not keep the end of the relay waiting", async () => {
    const ended = relay();
    browser.say(...HANDSHAKE, ...KEY);
    await vi.advanceTimersByTimeAsync(0);
    browser.hangUp();
    await vi.advanceTimersByTimeAsync(0);
    expect(closed).toBe(1);
    await ended;
    expect(news()).toEqual([...HANDSHAKE, ...KEY, ...KEY_UP]);
  });

  it("does not matter to a console that is gone", async () => {
    const ended = relay({ canInject: () => may });
    browser.say(...HANDSHAKE, ...KEY, ...DRAG);
    await vi.advanceTimersByTimeAsync(0);
    upstream.broken = named("OSError");
    may = false;
    await vi.advanceTimersByTimeAsync(LET_GO_WITHIN_S * 1000);
    browser.hangUp();
    expect(await ended).toEqual({ driven: 0, races: [] });
  });

  it("does not keep a relay whose console has stopped reading", async () => {
    const ended = relay();
    browser.say(...HANDSHAKE, ...KEY);
    await vi.advanceTimersByTimeAsync(0);
    vi.spyOn(upstream, "write").mockReturnValue(new Promise(() => undefined));
    browser.hangUp();
    await vi.advanceTimersByTimeAsync(LET_GO_WAIT_S * 1000 - 1);
    expect(closed).toBe(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(closed).toBe(1);
    await ended;
    expect(vi.getTimerCount()).toBe(0);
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
