//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { encodeControlFrame } from "../../control-channel/index.ts";
import { MAX_WAITING_CHARS } from "../../hub/index.ts";
import { noopLogger } from "../../telemetry/index.ts";
import { loadGolden, must } from "../../testing/golden.ts";
import {
  BrowserOutbox,
  FAR_BEHIND_CHARS,
  HOLD_UP_MS,
  LAST_WORDS_MS,
  type OutboxOptions,
  PATIENCE_MS,
  SessionPace,
  type SlowConnection,
} from "./browser-outbox.ts";

type Got = number | "last screen";
type Kind = "term" | "snapshot" | "other";
interface Step {
  send?: [Kind, number][];
  held_up?: boolean;
  reads?: string;
  frames?: number | null;
  silent?: true;
  idle?: true;
}
const { limits, rows } = loadGolden<{
  limits: { waiting: number; far_behind: number };
  rows: {
    name: string;
    steps: Step[];
    browsers: Record<string, { got: Got[]; closed: [number, string] | null; asked: number }>;
  }[];
}>("slowbrowser_golden.json");

const IDLE_S = 600;

/** The connection to a browser: a send is done once the browser read it. */
class Reader implements SlowConnection {
  readonly got: Got[] = [];
  closed: [number, string] | null = null;
  asked = 0;
  #mayRead = 0;
  readonly #unread: { read: () => void; fail: (error: Error) => void }[] = [];

  reads(frames: number | null): void {
    this.#mayRead += frames ?? Number.POSITIVE_INFINITY;
    this.#take();
  }

  /** Its end of the connection is gone. */
  leave(): void {
    for (const { fail } of this.#unread.splice(0)) {
      fail(new Error("connection closed"));
    }
  }

  #take(): void {
    while (this.#mayRead > 0 && this.#unread.length > 0) {
      this.#mayRead -= 1;
      this.#unread.shift()?.read();
    }
  }

  deliver(text: string): Promise<void> {
    return new Promise((resolve, reject) => {
      const read = () => {
        this.got.push(numberOf(text));
        resolve();
      };
      this.#unread.push({ read, fail: reject });
      this.#take();
    });
  }

  close(code: number, reason = ""): void {
    this.closed ??= [code, reason];
  }

  receive = async () => "typed";
}

/** A frame of so many characters that begins with its number. */
function frame(number: number | "last", kind: Kind, characters: number): string {
  if (kind === "term") {
    return `${number}|`.padEnd(characters, ".");
  }
  const bare = encodeControlFrame({ type: kind, x: `${number}|` }).length;
  return encodeControlFrame({ type: kind, x: `${number}|${".".repeat(Math.max(0, characters - bare))}` });
}

function numberOf(text: string): Got {
  const head = text.split("|")[0] as string;
  return head.endsWith("last") ? "last screen" : Number(head.split('"').at(-1));
}

function outboxFor(reader: Reader, pace: SessionPace, options: Partial<OutboxOptions> = {}): BrowserOutbox {
  return new BrowserOutbox(reader, pace, {
    idleS: IDLE_S,
    lastScreen: async () => frame("last", "snapshot", 0),
    askForScreen: async () => {
      reader.asked += 1;
    },
    logger: noopLogger,
    ...options,
  });
}

const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
/** Until nothing moves any more, well before anybody gives up. */
const settled = () => pass(HOLD_UP_MS / 4);

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("a browser that reads slowly", () => {
  it("may be behind by as much as in the reference", () => {
    expect({ waiting: MAX_WAITING_CHARS, far_behind: FAR_BEHIND_CHARS }).toEqual(limits);
  });

  it.each(rows)("is sent what it is in the reference: $name", async ({ steps, browsers }) => {
    const pace = new SessionPace();
    const there = new Map(Object.keys(browsers).map((name) => [name, new Reader()]));
    const outboxes = new Set([...there.values()].map((reader) => outboxFor(reader, pace)));
    const toAll = async (frames: string[]) => {
      for (const text of frames) {
        await Promise.all([...outboxes].map((outbox) => outbox.sendText(text).catch(() => outboxes.delete(outbox))));
      }
    };
    let count = 0;
    let sending = Promise.resolve();
    for (const { send, held_up, reads, frames, silent } of steps) {
      if (send !== undefined) {
        await sending;
        let isDone = false;
        sending = toAll(send.map(([kind, characters], at) => frame(count + at, kind, characters))).then(() => {
          isDone = true;
        });
        count += send.length;
        await settled();
        expect(!isDone).toBe(held_up);
      } else if (reads !== undefined) {
        must(there.get(reads), reads).reads(frames as number | null);
        await settled();
      } else {
        await pass(2 * (silent ? HOLD_UP_MS : IDLE_S * 1000));
      }
    }
    await sending;
    await settled();
    const outcome = [...there].map(([name, { got, closed, asked }]) => [name, { got, closed, asked }]);
    expect(Object.fromEntries(outcome)).toEqual(browsers);
  });
});

const LINE = frame(1, "term", 10);

describe("a connection with an outbox", () => {
  const alone = (options: Partial<OutboxOptions> = {}) => {
    const reader = new Reader();
    const pace = new SessionPace();
    return { reader, pace, outbox: outboxFor(reader, pace, options) };
  };

  it("waits for a send only as long as one takes that keeps up", async () => {
    const { reader, outbox } = alone();
    let isSent = false;
    const sending = outbox.sendText(LINE).then(() => {
      isSent = true;
    });
    await pass(PATIENCE_MS - 1);
    expect(isSent).toBe(false);
    await pass(1);
    await sending;
    reader.reads(null);
    await settled();
    expect(reader.got).toEqual([1]);
  });

  it("tells a sender whose frame did not arrive", async () => {
    const { reader, outbox } = alone();
    const sending = outbox.sendText(LINE);
    const said = expect(sending).rejects.toThrow("connection closed");
    reader.leave();
    await said;
  });

  it("ends when the browser goes while something waits", async () => {
    const { reader, outbox } = alone();
    await Promise.all([outbox.sendText(LINE), outbox.sendText(LINE), pass(PATIENCE_MS)]);
    reader.leave();
    await settled();
    await expect(outbox.sendText(LINE)).rejects.toThrow("connection closed");
    expect(reader.got).toEqual([]);
  });

  it("says goodbye after what waits", async () => {
    const { reader, outbox } = alone();
    await Promise.all([outbox.sendText(LINE), outbox.sendText(frame(2, "term", 10)), pass(PATIENCE_MS)]);
    outbox.close(4410, "taken back");
    outbox.close(1000);
    await expect(outbox.sendText(LINE)).rejects.toThrow("connection closed");
    await pass(LAST_WORDS_MS - 1);
    expect(reader.closed).toBeNull();
    reader.reads(null);
    await outbox.stop();
    expect(reader.got).toEqual([1, 2]);
    expect(reader.closed).toEqual([4410, "taken back"]);
  });

  it("says goodbye all the same to one that does not read", async () => {
    const { reader, outbox } = alone();
    await Promise.all([outbox.sendText(LINE), pass(PATIENCE_MS)]);
    outbox.close(4410, "taken back");
    await pass(LAST_WORDS_MS);
    expect(reader.closed).toEqual([4410, "taken back"]);
  });

  it("hears nothing more once it closes", async () => {
    const { outbox } = alone();
    expect(await outbox.receive(1)).toBe("typed");
    const last = outbox.receive(1);
    outbox.close(1000);
    expect(await last).toBeUndefined();
    expect(await outbox.receive(1)).toBeUndefined();
  });

  it("closes one whose screen may not be shown", async () => {
    const other = new Reader();
    const { reader, pace, outbox } = alone({ lastScreen: () => Promise.reject(new Error("no answer")) });
    other.reads(null);
    outboxFor(other, pace);
    const sent = [outbox.sendText(LINE)];
    await pass(PATIENCE_MS);
    sent.push(outbox.sendText(frame(2, "term", MAX_WAITING_CHARS + 1)));
    reader.reads(null);
    await settled();
    await Promise.all(sent);
    expect(reader.closed).toEqual([1013, "reading too slowly"]);
  });

  it("asks for a screen when there was none yet", async () => {
    const { reader, outbox } = alone({ lastScreen: async () => undefined });
    // The second one is dropped while the first is still waited for.
    const sent = [outbox.sendText(LINE), outbox.sendText(frame(2, "term", MAX_WAITING_CHARS + 1))];
    reader.reads(null);
    await settled();
    await Promise.all(sent);
    expect([reader.got, reader.asked]).toEqual([[1], 1]);
  });

  it("holds up nobody once it is stopped", async () => {
    const { pace, outbox } = alone();
    const sending = [LINE, frame(2, "term", FAR_BEHIND_CHARS + 1)].map((text) => outbox.sendText(text));
    await pass(PATIENCE_MS);
    let isOver = false;
    const all = Promise.all(sending).then(() => {
      isOver = true;
    });
    await pass(1);
    expect(isOver).toBe(false);
    await outbox.stop();
    await all;
    expect(pace.outboxes.size).toBe(0);
  });
});
