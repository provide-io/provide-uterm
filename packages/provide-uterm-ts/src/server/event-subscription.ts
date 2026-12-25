//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The events of one worker as they happen, kept until their reader takes them.
 *
 * Port of `watch` of the Python module `provide.uterm.server.bridge.hub.event_bus`
 * and of `EventView`. What a reader does not take in time is bounded by number
 * and by size, and the oldest goes first.
 */

import { redactEventsForRecipient, validatePatternSafety } from "../hub/index.ts";
import { compilePyPattern } from "../pycompat/index.ts";
import type { StoredEvent } from "./event-log.ts";
import type { Reader } from "./output-policy.ts";
import type { SessionHub } from "./session-hub.ts";

/** How many events wait for one reader. */
export const MAX_QUEUED_EVENTS = 500;

/** How much they may come to, in bytes of JSON. */
export const MAX_QUEUED_BYTES = 1024 * 1024;

/** How many may watch one worker. */
export const MAX_WATCHERS_PER_WORKER = 100;

/** How much of a screen a pattern is looked for in, in characters. */
const MAX_MATCHED_CHARS = 8192;

/** More watch a worker than may. */
export class TooManyWatchersError extends Error {}

type Item = Record<string, unknown>;

/** What a reader wants of the events. */
export interface EventFilter {
  /** Only events of these types. All of them when not given. */
  types?: ReadonlySet<string> | undefined;
  /** Only events whose screen this occurs in. */
  pattern?: RegExp | undefined;
  /** Go on with the next worker when one goes, and never be `"ended"` by that. */
  everyWorker?: boolean | undefined;
}

/** What came of waiting for an event. */
export type Awaited = { event: Item } | "ended" | "timed out";

/**
 * A pattern somebody wants screens watched for.
 *
 * @throws {Error} When it is none, or one that could be searched for for ever.
 */
export function compileWatchPattern(pattern: string): RegExp {
  validatePatternSafety(pattern);
  return compilePyPattern(pattern);
}

/** Whether `pattern` occurs in the screen of `event`. One without has an empty one. */
function screenMatches(event: Item, pattern: RegExp): boolean {
  const screen = String((event.data as Item).screen ?? "");
  return screen.slice(0, MAX_MATCHED_CHARS).search(pattern) !== -1;
}

const ENCODER = new TextEncoder();
const DECODER = new TextDecoder();

const sizeOf = (item: Item): number => ENCODER.encode(JSON.stringify(item)).length;

/** The last `count` bytes of `text`, without the rest of a character that began before them. */
function tail(text: Uint8Array, count: number): string {
  let start = text.length - count;
  while (((text[start] ?? 0) & 0xc0) === 0x80) {
    start += 1;
  }
  return DECODER.decode(text.subarray(start));
}

/** The field of an event that carries what the terminal showed. */
const TEXT_FIELDS: Readonly<Record<string, string>> = { term: "data", snapshot: "screen" };

/**
 * `item` in no more than `limit` bytes, with the newest of its text, or nothing
 * when it is not its text that is long.
 */
export function fitted(item: Item, limit: number): { item: Item; bytes: number } | undefined {
  const whole = sizeOf(item);
  if (whole <= limit) {
    return { item, bytes: whole };
  }
  const data = item.data as Item;
  const field = TEXT_FIELDS[item.type as string] ?? "formatted";
  const text = data[field];
  if (typeof text !== "string") {
    return undefined;
  }
  const rest = item.type === "snapshot" && "raw_tail" in data ? { raw_tail: "" } : {};
  const encoded = ENCODER.encode(text);
  let best: { item: Item; bytes: number } | undefined;
  let low = 0;
  let high = Math.min(encoded.length, limit);
  while (low <= high) {
    const keep = Math.floor((low + high) / 2);
    const candidate = { ...item, data: { ...data, ...rest, [field]: tail(encoded, keep) } };
    const bytes = sizeOf(candidate);
    if (bytes <= limit) {
      best = { item: candidate, bytes };
      low = keep + 1;
    } else {
      high = keep - 1;
    }
  }
  return best;
}

/** One reader of one worker's events, from when it is made until {@link close}. */
export class EventSubscription {
  /** How many events its reader never got. */
  dropped = 0;
  readonly #hub: SessionHub;
  readonly #workerId: string;
  readonly #reader: Reader;
  readonly #filter: EventFilter;
  readonly #queue: { item: Item; bytes: number }[] = [];
  readonly #stop: () => void;
  #bytes = 0;
  #ended = false;
  #wake: (() => void) | undefined;

  /** @throws {TooManyWatchersError} When the worker is watched by as many as may. */
  constructor(hub: SessionHub, workerId: string, reader: Reader, filter: EventFilter = {}) {
    if (hub.events.watcherCount(workerId) >= MAX_WATCHERS_PER_WORKER) {
      throw new TooManyWatchersError("too many watchers of this session");
    }
    this.#hub = hub;
    this.#workerId = workerId;
    this.#reader = reader;
    this.#filter = filter;
    this.#stop = hub.events.watch(workerId, {
      onEvent: (event) => this.#take(event),
      onClosed: filter.everyWorker === true ? undefined : () => this.#end(),
    });
  }

  /** The next event its reader may see, unless the worker goes or `timeoutMs` pass first. */
  async next(timeoutMs: number): Promise<Awaited> {
    const until = performance.now() + timeoutMs;
    for (;;) {
      if (this.#queue.length === 0 && !this.#ended) {
        await this.#somethingUntil(until);
      }
      const waiting = this.#queue.shift();
      if (waiting === undefined) {
        return this.#ended ? "ended" : "timed out";
      }
      this.#bytes -= waiting.bytes;
      const event = await this.#shown(waiting.item);
      if (event !== undefined) {
        return { event };
      }
    }
  }

  /** Take no more events, and keep nobody waiting. */
  close(): void {
    this.#stop();
    this.#queue.length = 0;
    this.#end();
  }

  #take(event: StoredEvent): void {
    const { types, pattern } = this.#filter;
    if (types !== undefined && !types.has(event.type)) {
      return;
    }
    // Under a policy a pattern is for what the reader is shown, not for this.
    if (pattern !== undefined && this.#hub.outputRules === undefined && !screenMatches(event, pattern)) {
      return;
    }
    const kept = fitted({ worker_id: this.#workerId, ...event }, MAX_QUEUED_BYTES);
    if (kept === undefined) {
      this.#drop();
      return;
    }
    while (this.#queue.length >= MAX_QUEUED_EVENTS || this.#bytes + kept.bytes > MAX_QUEUED_BYTES) {
      this.#bytes -= (this.#queue.shift() as { bytes: number }).bytes;
      this.#drop();
    }
    this.#queue.push(kept);
    this.#bytes += kept.bytes;
    this.#wake?.();
  }

  #drop(): void {
    this.dropped += 1;
    this.#hub.store.metric("event_bus_subscriber_drop_total");
  }

  #end(): void {
    this.#ended = true;
    this.#wake?.();
  }

  #somethingUntil(until: number): Promise<void> {
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        this.#wake = undefined;
        resolve();
      };
      const timer = setTimeout(done, until - performance.now());
      this.#wake = done;
    });
  }

  /** An event as its reader may see it, or nothing when its pattern is not in that. */
  async #shown(item: Item): Promise<Item | undefined> {
    const { outputRules } = this.#hub;
    if (outputRules === undefined) {
      return item;
    }
    const recipient = { workerId: this.#workerId, ws: this.#reader, role: undefined };
    const [event] = (await redactEventsForRecipient(outputRules, [item], recipient)) as [Item];
    const { pattern } = this.#filter;
    return pattern === undefined || screenMatches(event, pattern) ? event : undefined;
  }
}
