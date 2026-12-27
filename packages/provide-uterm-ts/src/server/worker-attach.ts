//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Attaching a started session's connector to the hub as a worker.
 *
 * This is the piece that makes a lease mean something. The hub arbitrates over
 * *workers*: `tryAcquireRest` refuses `no_worker` unless a socket is attached,
 * `waitForSnapshot` asks the worker for a screen and waits for one to come
 * back, and a `pause` frame is what actually stops the session. A session that
 * had merely been started would satisfy none of that, and a route that granted
 * a lease anyway would be lying about who is driving the terminal.
 *
 * ## The transport is in-process, and everything either side of it is real
 *
 * The reference's `HostedSessionRuntime` dials its own server over a
 * WebSocket: `ws://.../ws/worker/{id}/term`. Here the same two ends are joined
 * directly instead — the hub writes an
 * encoded frame, this decodes it, and {@link WorkerLink} — the real worker-side
 * protocol, ported and tested in `bridge/worker-link.ts` — decides what it
 * means. What comes back goes through the hub's real inbound handling.
 *
 * So the *frames* are real (encoded and decoded through `control-channel`),
 * the *worker* is real (a live connector, started by the runtime), and the
 * *decisions* on both ends are the ported ones. What is missing is a network
 * hop between two things running in one process, which was never where any of
 * the behaviour lived: the reference loops back to itself over localhost.
 *
 * A `snapshot_req` therefore travels the whole way — hub, frame, decoder,
 * link, connector, frame, hub — and lands in `state.lastSnapshot` before the
 * poll that is waiting for it reads again.
 */

import { WORKER_REPLACED_CLOSE_CODE, WorkerLink, type WorkerLinkTarget } from "../bridge/index.ts";
import type { SessionConnector, WorkerMessage } from "../connectors/index.ts";
import { ControlFrameDecoder } from "../control-channel/index.ts";
import type { InputMode, WorkerSocket } from "../hub/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { rawErrorText } from "./error-text.ts";
import type { SessionHub } from "./session-hub.ts";
import type { SessionRecording } from "./session-recording.ts";
import { acceptWorkerFrame, acceptWorkerOutput } from "./worker-inbound.ts";
import { workerJoined, workerLeft } from "./worker-presence.ts";
import { watchLeases } from "./ws/housekeeping.ts";

/**
 * How long to wait after a poll that found nothing, in milliseconds.
 *
 * The reference's run loop sleeps 0.05 s when `poll_messages()` comes back
 * empty, so a connector with no wait of its own is not polled in a hot loop.
 */
export const POLL_IDLE_MS = 50;

/**
 * How long to wait after a poll that threw, in milliseconds, by how many have
 * thrown in a row. The reference's run-loop backoff, `[0.25, 0.5, 1.0, 2.0,
 * 5.0]` seconds, staying on the last step.
 */
export const POLL_ERROR_BACKOFF_MS: readonly number[] = [250, 500, 1000, 2000, 5000];

/**
 * Shortest gap between two reports of the same recording failure, in seconds.
 *
 * A store that has stopped taking writes fails on every frame, and a busy
 * session sends many: reported each time, one full disk would flood the log
 * and rewrite `last_error` on every keystroke. A failure with a different
 * message is reported at once.
 */
export const RECORDING_REPORT_INTERVAL_S = 30;

/**
 * Settle with `work`, or reject with `signal`'s reason as soon as it aborts.
 *
 * The work is not cancelled — nothing here can cancel a connector's promise —
 * only no longer waited for; what it settles with afterwards is dropped.
 */
export function untilAborted<T>(work: Promise<T>, signal: AbortSignal | undefined): Promise<T> {
  if (signal === undefined) {
    return work;
  }
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(signal.reason);
    if (signal.aborted) {
      onAbort();
    }
    signal.addEventListener("abort", onAbort);
    work.then(
      (value) => {
        signal.removeEventListener("abort", onAbort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(error);
      },
    );
  });
}

/** Wait `ms` without holding the process open for it. */
function idle(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms).unref();
  });
}

/**
 * What ended an attachment: the hub closed the connection, another worker took
 * its place, or there is no program or peer behind the connector any more.
 */
export type Dropped = "closed" | "replaced" | "ended";

/** A connector attached to the hub, and the way to take it back off. */
export interface AttachedWorker {
  /** Detach from the hub. The connector itself is the runtime's to stop. */
  detach(): Promise<void>;
  /** Hand the hub what the connector answered to something it was asked outside the terminal. */
  deliver(messages: readonly WorkerMessage[]): Promise<void>;
  /** Settles when the attachment has ended by itself, with what ended it. */
  readonly dropped: Promise<Dropped>;
}

/** What is told of a connector's output, and asked now and then whether to keep its screen. */
export interface AttachedKeeper {
  noteOutput(): void;
  saveIfDue(): void;
}

/** Options for {@link attachConnector}. Defaults are the real clock. */
export interface AttachOptions {
  /** Wall seconds, as every timestamp on this wire is in. */
  now?: (() => number) | undefined;
  /**
   * The session's recording, written to as traffic crosses the attachment.
   *
   * Where the reference's runtime logs: every frame the worker sends, every
   * chunk it receives, and the start of the run. The recording decides for
   * itself whether anything is written, so a session that does not record is
   * handed one that is not open, or none.
   */
  recording?: SessionRecording | undefined;
  /** What keeps the screen of a captured session, whether or not it is recorded. */
  keeper?: AttachedKeeper | undefined;
  /** How the poll loop waits. A real, unreferenced timer unless a test says otherwise. */
  sleep?: ((ms: number) => Promise<void>) | undefined;
  /**
   * Told the text of every failure the attachment survives — a poll that
   * threw, or traffic the hub or the recording could not take. The
   * reference's run loop stores the same text as the runtime's `_last_error`.
   */
  onError?: ((error: string) => void) | undefined;
  /** Told that polling goes well again after it had failed. */
  onRecovered?: (() => void) | undefined;
  /**
   * Stops an attachment that has not finished yet. Aborted, the attachment
   * stops waiting for its first screen, takes its worker back off the hub
   * and rejects with the signal's reason.
   */
  signal?: AbortSignal | undefined;
  /**
   * Where those failures are logged. The reference's runtime module logger
   * unless a test says otherwise: a failure nobody can see is how a recording
   * that stopped writing goes unnoticed.
   */
  logger?: Logger | undefined;
}

/**
 * Attach `connector` to `hub` as the worker for `sessionId`.
 *
 * @param mode The input mode the session is configured in. Sent as the
 *   worker's hello would send it, because the hub's own `inputMode` — not the
 *   session definition's — is what an acquire is refused against.
 */
export async function attachConnector(
  hub: SessionHub,
  sessionId: string,
  connector: SessionConnector,
  mode: InputMode,
  options: AttachOptions = {},
): Promise<AttachedWorker> {
  const now = options.now ?? (() => Date.now() / 1000);
  const recording = options.recording;
  const sleep = options.sleep ?? idle;
  const logger = options.logger ?? getLogger("provide.uterm.server.runtime");
  /** Set on detach. The poll loop checks it after every await. */
  let detached = false;
  let drop!: (why: Dropped) => void;
  const dropped = new Promise<Dropped>((resolve) => {
    drop = resolve;
  });
  /** What the connector shows as it is asked to, for the link's synchronous read. */
  let screen: WorkerMessage | undefined;

  /** Another worker may have taken this session while a poll or delivery was in flight. */
  function current(): boolean {
    if (hub.registry.get(sessionId)?.workerWs !== socket) {
      detached = true;
      drop("closed");
    }
    return !detached;
  }

  /**
   * Hand everything a connector produced to the hub, then to the recording.
   *
   * Through the same door as a worker that connected over a socket.
   *
   * Each message is logged after it is broadcast, as the reference's
   * `_send_outbound_frame` logs a frame after its socket write. A recording
   * that cannot write does not hold back the live session: its failure is
   * reported through {@link record} and every message still reaches the hub.
   * Only a failure of the hub's own handling is thrown.
   */
  async function inbound(messages: readonly WorkerMessage[]): Promise<void> {
    for (const message of messages) {
      if (!current()) {
        return;
      }
      const source = { hub, workerId: sessionId, socket, now: now() };
      if (message.type === "term") {
        options.keeper?.noteOutput();
        await acceptWorkerOutput(source, String(message.data));
      } else {
        await acceptWorkerFrame(source, message);
      }
      // The worker's message, not the hub's frame.
      await record(() => recording?.logOutbound(message));
    }
  }

  /**
   * The connector, in the shape {@link WorkerLink} drives a worker through.
   *
   * The link is the *decisions* — which control action pauses, what a resize
   * does to a malformed number, that a snapshot request is answered only when
   * there is a screen. This is only the connector underneath them.
   */
  const target: WorkerLinkTarget = {
    send: async (data) => {
      await inbound(await connector.handleInput(data));
    },
    setSize: async () => {
      // The reference shell connector has no terminal to resize either: its
      // screen is a fixed 80x25 transcript. A connector that did would take
      // the size here.
    },
    setHijacked: async (enabled) => {
      await inbound(await connector.handleControl(enabled ? "pause" : "resume"));
    },
    requestStep: async () => {
      await inbound(await connector.handleControl("step"));
    },
    getSnapshot: () => screen as Record<string, unknown> | undefined,
  };

  /**
   * Report a failure the attachment carries on past. Never throws.
   *
   * The reference's run loop catches whatever ended its connection — a poll,
   * a socket write, a recording store that could not write (disk full,
   * EACCES) — logs `hosted_session_runtime_failed`, keeps the text as
   * `_last_error`, and records a `runtime_error`. Here, where nothing is
   * awaiting the work that failed, a rejection that escaped would be an
   * unhandled one, and Node exits on those: a full disk would take every
   * session down with it. So the same three things are done, and the
   * `runtime_error` entry is best-effort — the store that just failed is the
   * one it would be written to, and its failing again is logged, not thrown.
   */
  async function report(error: unknown): Promise<void> {
    // As it is, for whoever is told of it and for the recording, which both take the secrets out of it.
    const text = rawErrorText(error);
    logger.warn({ session_id: sessionId, error: diagnosticCode(error) }, "hosted_session_runtime_failed");
    options.onError?.(text);
    try {
      await recording?.logEvent("runtime_error", { error: text });
    } catch (recordError) {
      logger.warn({ session_id: sessionId, error: diagnosticCode(recordError) }, "hosted_session_recording_failed");
    }
  }

  /** The last recording failure reported, and when: see {@link record}. */
  let lastRecordingReport: { text: string; at: number } | undefined;

  /**
   * Write to the recording, and report a failure rather than throw it.
   *
   * The recording is a record of the session, not part of it: a store that
   * cannot write (disk full, EACCES) must not cost a viewer a frame, the
   * connector a keystroke, or the session its start. So a failure here is
   * reported — through the same {@link report} as any other — and the
   * traffic goes on. The same failure is reported again only once
   * {@link RECORDING_REPORT_INTERVAL_S} has passed; a different one at once.
   */
  async function record(write: () => Promise<void> | undefined): Promise<void> {
    try {
      await write();
    } catch (error) {
      const text = rawErrorText(error);
      const at = now();
      if (lastRecordingReport?.text === text && at - lastRecordingReport.at < RECORDING_REPORT_INTERVAL_S) {
        return;
      }
      lastRecordingReport = { text, at };
      await report(error);
    }
  }

  // This link stays in process. It never connects to a manager.
  const link = new WorkerLink({ workerId: sessionId, managerUrl: "", worker: target, now });
  // What the link decides to send back travels the same path a worker's own
  // socket write would: straight into the hub's inbound handling. Nothing
  // awaits it, so a failure on the way is reported here rather than left to
  // become an unhandled rejection.
  link.onSend((message) => {
    void inbound([message]).catch(report);
  });

  const decoder = new ControlFrameDecoder();
  /**
   * The hub's end of the wire.
   *
   * Everything the hub sends a worker is either a DLE/STX control frame or raw
   * terminal bytes, and the decoder is what tells them apart — the same
   * decoder a socket reader would feed.
   */
  const socket: WorkerSocket = {
    sendText: async (payload) => {
      // Recorded as it arrives and before it is acted on, in the reference's
      // order: the raw chunk, then each thing it decoded to. A recording that
      // fails is reported and the input still reaches the connector: a full
      // disk must not swallow what an operator types.
      // Closing or replacing this socket can interrupt any recording write
      // or screen read. Do not resume a stale command after that wait.
      if (detached) {
        return;
      }
      await record(() => recording?.logWireRecv(payload));
      for (const chunk of decoder.feed(payload)) {
        if (detached) {
          return;
        }
        await record(() =>
          chunk.kind === "data" ? recording?.logSend(chunk.data) : recording?.logControlRecv(chunk.control),
        );
        if (detached) {
          return;
        }
        if (chunk.kind === "data") {
          await link.handleData(chunk.data);
        } else {
          if (chunk.control.type === "snapshot_req") {
            screen = await connector.getSnapshot();
            if (detached) {
              return;
            }
          }
          await link.handleControl(chunk.control);
        }
      }
    },
    close: (code) => {
      detached = true;
      drop(code === WORKER_REPLACED_CLOSE_CODE ? "replaced" : "closed");
    },
  };

  // An attachment stopped before it began registers nothing.
  options.signal?.throwIfAborted();
  const leaseEnded = hub.registerWorker(sessionId, socket, mode);
  const stopWatching = watchLeases(hub, sessionId);
  try {
    await untilAborted(workerJoined(hub, sessionId, leaseEnded), options.signal);
    // The reference's `runtime_started`, written as its worker connects and
    // before the first screen it sends. A recording that cannot take it is
    // reported, as it would be later: the session still comes up.
    await untilAborted(
      record(() => recording?.logEvent("runtime_started", { session_id: sessionId })),
      options.signal,
    );
    // The reference's worker sends a snapshot as soon as it connects, which is
    // why `GET /api/sessions/{id}/snapshot` answers with a screen before
    // anybody has typed anything. Sent through the same inbound path as every
    // later one.
    await untilAborted(
      connector.getSnapshot().then((snapshot) => inbound([snapshot])),
      options.signal,
    );
  } catch (error) {
    // An attachment that never finished — the connector had no screen, the
    // hub could not take it, or it was stopped — is taken back off the hub,
    // as the reference's worker socket closes with the connection that
    // failed: left registered, the hub would lease a worker nobody is
    // polling. The poll loop has not started yet, so there is nothing else to
    // stop. A cleanup that fails as well does not replace the failure that
    // caused it.
    stopWatching();
    await workerLeft(hub, sessionId, socket).catch(() => undefined);
    throw error;
  }

  /**
   * Poll the connector for output it produced on its own.
   *
   * The reference's `_bridge_session` polls `poll_messages()` in its run loop
   * beside the socket read, sends whatever comes back through the same path
   * as every other frame — broadcast, recorded, annotated — and sleeps 50 ms
   * when nothing did. Input reaches this worker through the socket's own
   * handler, so the loop has nothing to multiplex with and simply waits for
   * each poll: the reference's 0.5 s timeout exists only to get back to its
   * socket read, and cancelling a poll here would lose whatever it had read.
   *
   * A poll that throws ends the reference's connection, which it records as a
   * `runtime_error` and retries on its backoff. There is no connection here
   * to drop, so the error is reported and the poll retried on the same
   * schedule; an iteration that succeeds all the way through starts the
   * schedule over. Handing what a poll returned to the hub fails the same way
   * and is treated the same way: in the reference both run inside the one
   * `try` its run loop catches.
   *
   * The recording is the exception. A store that keeps failing is reported
   * by {@link record}, at most once per {@link RECORDING_REPORT_INTERVAL_S}
   * for the same failure, and never reaches this loop: backing off for it
   * would throttle a live session's output to the slowest step because its
   * disk is full.
   *
   * The first output comes after the first screen, which a shell has nothing
   * to show on. So the screen is asked for once more behind that output, as
   * the reference's hub asks a worker that has just connected: a browser that
   * comes later is shown the welcome, and not an empty page.
   *
   * It is over with the program or the peer behind the connector.
   *
   * Detaching stops it. A poll still in flight then is not waited for — the
   * reference cancels it — and what it returns afterwards is dropped.
   */
  async function poll(): Promise<void> {
    let failures = 0;
    let isFirstOutput = true;
    while (!detached) {
      if (!connector.isConnected()) {
        // What it said last has been sent.
        drop("ended");
        return;
      }
      try {
        const messages = await connector.pollMessages();
        await inbound(messages);
        // Check even on a quiet poll, when no frame went through inbound.
        if (!current()) {
          return;
        }
        const kinds = new Set(messages.map((message) => message.type));
        if (isFirstOutput && kinds.has("term") && !kinds.has("snapshot") && connector.isConnected()) {
          isFirstOutput = false;
          await inbound([await connector.getSnapshot()]);
          if (!current()) {
            return;
          }
        }
        options.keeper?.saveIfDue();
        await record(() => recording?.logSettledScreen(() => connector.getSnapshot()));
        if (failures > 0) {
          failures = 0;
          options.onRecovered?.();
        }
        if (messages.length === 0 && connector.isConnected()) {
          await sleep(POLL_IDLE_MS);
        }
      } catch (error) {
        if (detached) {
          return;
        }
        await report(error);
        await sleep(POLL_ERROR_BACKOFF_MS[Math.min(failures, POLL_ERROR_BACKOFF_MS.length - 1)] as number);
        failures += 1;
      }
    }
  }
  void poll();

  return {
    detach: async () => {
      detached = true;
      stopWatching();
      await workerLeft(hub, sessionId, socket);
    },
    deliver: inbound,
    dropped,
  };
}
