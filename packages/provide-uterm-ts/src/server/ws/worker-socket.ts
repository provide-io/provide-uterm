//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A worker that connected over a socket: `/ws/worker/{worker_id}/term`.
 *
 * Port of `_ws_worker_term` of the Python module
 * `provide.uterm.server.bridge.routes.websockets_impl`.
 */

import { ControlFrameDecoder, ControlFrameProtocolError, encodeControlFrame } from "../../control-channel/index.ts";
import { closeReplaced, WorkerCapacityError, WorkerReplacedError, type WorkerSocket } from "../../hub/index.ts";
import type { SessionHub } from "../session-hub.ts";
import { acceptWorkerFrame, acceptWorkerOutput, InvalidWorkerFrameError } from "../worker-inbound.ts";
import { workerJoined, workerLeft } from "../worker-presence.ts";
import { MAX_WS_MESSAGE_BYTES, type SocketConnection, WS_IDLE_TIMEOUT_S } from "./connection.ts";
import { watchLeases } from "./housekeeping.ts";

/** The credential a worker presents, as the hub compares it: the scheme is written as it is written here. */
export function presentedWorkerToken(authorization: string | null): string {
  return authorization?.startsWith("Bearer ") ? authorization.slice("Bearer ".length).trim() : "";
}

/** Attach a worker to the hub for as long as it stays connected. */
export async function serveWorker(
  hub: SessionHub,
  workerId: string,
  connection: SocketConnection,
  authorization: string | null,
  arrival?: number,
): Promise<void> {
  if (!hub.admitsWorker(presentedWorkerToken(authorization))) {
    connection.close(1008, "authentication required");
    return;
  }
  await attachWorker(hub, workerId, connection, arrival, async () => {
    await hub.presence.requestSnapshot(workerId);
    await converse(hub, workerId, connection);
  });
}

/** Have `socket` be the worker for as long as `serve` takes. The browsers are told when it comes and goes. */
export async function attachWorker(
  hub: SessionHub,
  workerId: string,
  socket: WorkerSocket & Required<Pick<WorkerSocket, "close">>,
  arrival: number | undefined,
  serve: () => Promise<void>,
): Promise<void> {
  let leaseEnded: boolean;
  try {
    leaseEnded = hub.joinWorker(workerId, socket, arrival);
  } catch (error) {
    if (error instanceof WorkerReplacedError) {
      hub.logger.info({ worker_id: workerId }, "worker_replaced_before_registration");
      closeReplaced(socket);
      return;
    }
    if (!(error instanceof WorkerCapacityError)) {
      throw error;
    }
    socket.close(1008, error.message);
    return;
  }
  const stopWatching = watchLeases(hub, workerId);
  try {
    await workerJoined(hub, workerId, leaseEnded);
    await serve();
  } finally {
    stopWatching();
    await workerLeft(hub, workerId, socket);
  }
}

/** Take what the worker sends until it leaves, or cannot stay. */
async function converse(hub: SessionHub, workerId: string, connection: SocketConnection): Promise<void> {
  const decoder = new ControlFrameDecoder({ maxControlPayloadBytes: MAX_WS_MESSAGE_BYTES });
  for (;;) {
    const raw = await connection.receive(WS_IDLE_TIMEOUT_S);
    // Another connection may have taken this worker's place, and then nothing
    // that comes from here is the worker's any more.
    if (raw === undefined || hub.registry.get(workerId)?.workerWs !== connection) {
      return;
    }
    try {
      for (const chunk of decoder.feed(raw)) {
        const source = { hub, workerId, socket: connection, now: hub.wallNow() };
        if (chunk.kind === "data") {
          await acceptWorkerOutput(source, chunk.data);
          continue;
        }
        const mismatch = await acceptFrame(chunk.control);
        if (mismatch !== undefined) {
          await connection.sendText(encodeControlFrame(mismatch.frame));
          connection.close(mismatch.code, mismatch.frame.reason);
          return;
        }
      }
    } catch (error) {
      if (!(error instanceof ControlFrameProtocolError)) {
        throw error;
      }
      hub.logger.warn({ worker_id: workerId, error: error.message }, "ws_worker_bad_stream");
      connection.close(1003, error.message);
      return;
    }
  }

  /** Take one frame, and say why the worker has to go when it does. */
  async function acceptFrame(
    message: Record<string, unknown>,
  ): Promise<{ code: number; frame: { type: "error"; reason: string } } | undefined> {
    try {
      const frame = await acceptWorkerFrame({ hub, workerId, socket: connection, now: hub.wallNow() }, message);
      return frame === undefined ? undefined : { code: 1002, frame };
    } catch (error) {
      if (!(error instanceof InvalidWorkerFrameError)) {
        throw error;
      }
      // One bad frame does not end the session and everybody's view of it.
      hub.store.metric("ws_worker_frame_invalid_total");
      hub.logger.warn({ worker_id: workerId, error: error.message }, "ws_worker_frame_invalid");
      return hub.rejectsInvalidWorkerFrames
        ? { code: 1003, frame: { type: "error", reason: "invalid_frame" } }
        : undefined;
    }
  }
}
