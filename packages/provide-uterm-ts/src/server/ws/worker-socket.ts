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
import { makeWorkerConnectedFrame, makeWorkerDisconnectedFrame } from "../../frames/index.ts";
import { WorkerCapacityError } from "../../hub/index.ts";
import type { SessionHub } from "../session-hub.ts";
import { acceptWorkerFrame, acceptWorkerOutput, InvalidWorkerFrameError } from "../worker-inbound.ts";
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
): Promise<void> {
  if (!hub.admitsWorker(presentedWorkerToken(authorization))) {
    connection.close(1008, "authentication required");
    return;
  }
  let wasHijacked: boolean;
  try {
    wasHijacked = hub.connections.registerWorker(workerId, connection);
  } catch (error) {
    if (!(error instanceof WorkerCapacityError)) {
      throw error;
    }
    connection.close(1008, error.message);
    return;
  }
  const stopWatching = watchLeases(hub, workerId);
  try {
    hub.store.touchActivity(workerId);
    hub.logger.info({ worker_id: workerId }, "term_worker_connected");
    if (wasHijacked) {
      hub.store.notifyHijackChanged(workerId, { enabled: false });
      await hub.router.broadcastHijackState(workerId);
    }
    await hub.tell(workerId, makeWorkerConnectedFrame(workerId, { ts: hub.wallNow() }));
    await hub.presence.requestSnapshot(workerId);
    await converse(hub, workerId, connection);
  } finally {
    stopWatching();
    await workerGone(hub, workerId, connection);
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

/** The connection is over. Its browsers are told, unless another took its place. */
async function workerGone(hub: SessionHub, workerId: string, connection: SocketConnection): Promise<void> {
  const { shouldBroadcast, wasHijacked } = hub.connections.deregisterWorker(workerId, connection);
  if (shouldBroadcast) {
    hub.store.metric("ws_disconnect_total");
    hub.store.metric("ws_disconnect_worker_total");
    hub.logger.info({ worker_id: workerId }, "term_worker_disconnected");
    await hub.tell(workerId, makeWorkerDisconnectedFrame(workerId, { ts: hub.wallNow() }));
    if (wasHijacked) {
      hub.store.notifyHijackChanged(workerId, { enabled: false });
      await hub.router.broadcastHijackState(workerId);
    }
  }
  await hub.pruneIfIdle(workerId);
}
