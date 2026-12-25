//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A graphical session relayed between a browser and an upstream RFB server.
 *
 * Port of `provide.uterm.vnc.human_relay`. Upstream goes to the browser as raw
 * bytes; the browser goes upstream through {@link filterRfbClientInput}, so
 * keystrokes, pointer movement and clipboard writes are gated on a permission
 * check and a relay wired up without one forwards nothing.
 *
 * Five orderings here are load-bearing, and each is a bug if it is got wrong
 * rather than a preference.
 *
 * **The update driver waits for the client's first update request.** The
 * client's pixel format and encodings precede that request, so a driver that
 * started injecting earlier would have the server answer in its own format and
 * the client render those frames with swapped colours.
 *
 * **Every write upstream is serialised.** The driver and the filter both write
 * there, and a message split down the middle by the other is not a message.
 *
 * **Teardown stops the driver before it closes anything**, so the driver
 * starts no write into a stream being torn down.
 *
 * **What the browser holds down is let go of** when it may type no more, and
 * before the console is closed. Nobody else would: whoever has the console next
 * would type with Ctrl held.
 *
 * **A shutdown race is reported, not raised.** A closed pipe while the relay is
 * ending is the ordinary way this stops; anything else is a real fault and is
 * passed on.
 *
 * The driver exists because a client like noVNC sends one full update request
 * and then goes quiet: without it, an animating screen freezes on frame one.
 */

import { HeldInput } from "./held-input.ts";
import {
  type ByteSink,
  type ByteSource,
  filterRfbClientInput,
  mayInject,
  type RfbFilterOptions,
} from "./rfb-filter.ts";

/**
 * How often the driver asks upstream for an update, in seconds.
 *
 * About twenty-five a second: smooth enough for motion without flooding, and
 * an RFB server coalesces to actual damage so an idle screen stays cheap.
 */
export const DEFAULT_UPDATE_DRIVE_INTERVAL_S = 0.04;

/** How long the driver waits for the client's first request before giving up. */
export const DRIVE_HANDSHAKE_WAIT_S = 10;

/** How often it is asked whether the browser may still type, while it holds something down, in seconds. */
export const LEASE_CHECK_INTERVAL_S = 0.04;

/** How long an ending relay waits for the console to take what lets go of the keys, in seconds. */
export const RELEASE_WAIT_S = 1;

/**
 * The incremental FramebufferUpdateRequest the driver injects.
 *
 * The whole surface, incremental, with width and height left at their
 * sixteen-bit maximum — the server clamps them to the real framebuffer.
 */
export const DRIVE_FBUR: Uint8Array = new Uint8Array([3, 1, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);

/** Where the relay's bytes come from and go. */
export interface RelayStreams {
  /** The browser's input, filtered on its way upstream. */
  browserRead: ByteSource;
  /** The browser's screen. */
  browserWrite: ByteSink;
  /** The upstream server's output, and how to stop reading it. */
  upstreamRead: AsyncIterable<Uint8Array>;
  /** The upstream server's input. */
  upstreamWrite: ByteSink;
  /** Close the upstream, which nobody is watching any more, once it has what was written to it. */
  closeUpstream(): void;
}

/** What a caller may say about a relay. */
export interface HumanRelayOptions extends Omit<RfbFilterOptions, "onClientReady" | "onInjected"> {
  /** Seconds. Absent or not positive means no driver at all. */
  driveUpdateIntervalS?: number | undefined;
  /** Called once the upstream side has drained and ended: the browser side is to end too. */
  onUpstreamEof?: (() => void) | undefined;
}

/**
 * Whether a pump failure is the ordinary end of a relay or a real fault.
 *
 * The reference treats `OSError` and `ValueError` as races: a closed pipe, and
 * a read on a stream that has been closed under it. The platform's errors of
 * that kind carry a code. A `TypeError` is a mistake in the program, and one
 * swallowed as a race would hide the fault worth seeing.
 */
export function isShutdownRace(error: unknown): boolean {
  const { code, name } = (error ?? {}) as { code?: unknown; name?: unknown };
  return typeof code === "string" || name === "OSError" || name === "ValueError";
}

/**
 * A queue that runs one write at a time.
 *
 * Standing in for the reference's lock: the driver and the filter both write
 * upstream, and a message interleaved with another is not a message.
 */
class WriteQueue implements ByteSink {
  readonly #sink: ByteSink;
  #tail: Promise<unknown> = Promise.resolve();

  constructor(sink: ByteSink) {
    this.#sink = sink;
  }

  write(data: Uint8Array): Promise<void> {
    const result = this.#tail.then(() => this.#sink.write(data));
    // The chain continues regardless of a failure, so one bad write does not
    // wedge every write after it.
    this.#tail = result.catch(() => undefined);
    return result;
  }
}

/** Wait, until `over` at the longest. */
function pause(seconds: number, over: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const done = (): void => {
      clearTimeout(timer);
      over.removeEventListener("abort", done);
      resolve();
    };
    const timer = setTimeout(done, seconds * 1000);
    over.addEventListener("abort", done);
    if (over.aborted) {
      done();
    }
  });
}

/** What a finished relay reports. */
export interface RelayResult {
  /** How many update requests the driver injected. */
  driven: number;
  /** Races of the shutdown, which are no failures. */
  races: unknown[];
}

/**
 * Relay a graphical session until either side ends.
 *
 * @throws {Error} On what is wrong with the browser's input, and on a failure
 *   of the upstream that is not a shutdown race.
 */
export async function runHumanRelay(streams: RelayStreams, options: HumanRelayOptions): Promise<RelayResult> {
  const upstream = new WriteQueue(streams.upstreamWrite);
  const races: unknown[] = [];
  const over = new AbortController();
  const interval = options.driveUpdateIntervalS ?? 0;
  let clientReady = false;
  let noteReady = (): void => undefined;
  let driven = 0;
  const held = new HeldInput();
  let watching: Promise<void> | undefined;

  async function pump(): Promise<void> {
    let gone: { error: unknown } | undefined;
    try {
      for await (const chunk of streams.upstreamRead) {
        if (gone !== undefined) {
          // Read all the same: leaving would destroy a stream that is still
          // to hear which keys are let go of.
          continue;
        }
        try {
          // Written as it comes: a live RFB peer sends its version banner and
          // then waits, and the browser has to see it.
          await streams.browserWrite.write(chunk);
        } catch (error) {
          gone = { error };
          options.onUpstreamEof?.();
        }
      }
    } finally {
      // After the pump has drained: the owner ends the browser side, which is
      // otherwise parked reading an idle browser once the server has gone.
      if (gone === undefined) {
        options.onUpstreamEof?.();
      }
    }
    if (gone !== undefined) {
      throw gone.error;
    }
  }

  /** Let go of what the browser holds down. */
  async function letGo(): Promise<void> {
    try {
      await Promise.all(held.release().map((message) => upstream.write(message)));
    } catch (error) {
      races.push(error);
    }
  }

  /** Let go as soon as the browser may type no more, for as long as it holds something down. */
  async function watch(): Promise<void> {
    while (held.any && !over.signal.aborted) {
      await pause(LEASE_CHECK_INTERVAL_S, over.signal);
      if (!mayInject(options)) {
        await letGo();
      }
    }
    watching = undefined;
  }

  async function drive(): Promise<void> {
    // Until the client's first update request, so that its pixel format and
    // encodings are already upstream.
    const asked = new AbortController();
    noteReady = () => asked.abort();
    await pause(DRIVE_HANDSHAKE_WAIT_S, AbortSignal.any([asked.signal, over.signal]));
    while (clientReady && !over.signal.aborted) {
      try {
        await upstream.write(DRIVE_FBUR);
      } catch (error) {
        // Upstream closed, or the relay is ending.
        races.push(error);
        return;
      }
      driven += 1;
      await pause(interval, over.signal);
    }
  }

  const pumped = pump().then(
    () => undefined,
    (error: unknown) => ({ error }),
  );
  const driving = interval > 0 ? drive() : undefined;
  let failed: { error: unknown } | undefined;
  try {
    await filterRfbClientInput(upstream, streams.browserRead, {
      ...options,
      onClientReady: () => {
        clientReady = true;
        noteReady();
      },
      onInjected: (message) => {
        held.note(message);
        if (held.any) {
          watching ??= watch();
        }
      },
    });
  } finally {
    // The driver stops first, and closing ends a write that an upstream which
    // stopped reading holds up. Both are waited for: work that outlives the
    // session it was for is nobody's.
    over.abort();
    const released = new AbortController();
    await Promise.race([letGo().then(() => released.abort()), pause(RELEASE_WAIT_S, released.signal)]);
    streams.closeUpstream();
    await driving;
    await watching;
    failed = await pumped;
  }
  if (failed !== undefined) {
    if (!isShutdownRace(failed.error)) {
      throw failed.error;
    }
    races.push(failed.error);
  }
  return { driven, races };
}
