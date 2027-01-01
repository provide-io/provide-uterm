//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A worker coming to the hub and leaving it, however it is connected, and who is told. */

import { makeWorkerConnectedFrame, makeWorkerDisconnectedFrame } from "../frames/index.ts";
import type { WorkerSocket } from "../hub/index.ts";
import type { SessionHub } from "./session-hub.ts";

/** Whoever held the worker holds nothing any more. */
async function tellReleased(hub: SessionHub, workerId: string): Promise<void> {
  hub.store.notifyHijackChanged(workerId, { enabled: false });
  await hub.router.broadcastHijackState(workerId);
}

/**
 * A worker is registered. Its browsers are told.
 *
 * @param leaseEnded What registering it answered.
 */
export async function workerJoined(hub: SessionHub, workerId: string, leaseEnded: boolean): Promise<void> {
  hub.store.touchActivity(workerId);
  hub.logger.info({ worker_id: workerId }, "term_worker_connected");
  if (leaseEnded) {
    await tellReleased(hub, workerId);
  }
  await hub.tell(workerId, makeWorkerConnectedFrame(workerId, { ts: hub.wallNow() }));
}

/** Take a worker off the hub. Its browsers are told, unless another has its place. */
async function takeOff(hub: SessionHub, workerId: string, socket: WorkerSocket): Promise<boolean> {
  const { shouldBroadcast, wasHijacked } = hub.connections.deregisterWorker(workerId, socket);
  if (shouldBroadcast) {
    await hub.externalRecording?.end(workerId, socket);
    hub.resetTurn?.(workerId);
    hub.events.closeWorker(workerId);
    const release = () => (wasHijacked ? tellReleased(hub, workerId) : undefined);
    // The reference tells of a tunnel's lease first.
    if (socket.isTunnel) {
      await release();
    }
    await hub.tell(workerId, makeWorkerDisconnectedFrame(workerId, { ts: hub.wallNow() }));
    if (!socket.isTunnel) {
      await release();
    }
  }
  await hub.pruneIfIdle(workerId);
  return shouldBroadcast;
}

/** A worker's connection is over. */
export async function workerLeft(hub: SessionHub, workerId: string, socket: WorkerSocket): Promise<void> {
  if (await takeOff(hub, workerId, socket)) {
    hub.store.metric("ws_disconnect_total");
    hub.store.metric("ws_disconnect_worker_total");
    hub.logger.info({ worker_id: workerId }, "term_worker_disconnected");
  }
}

/**
 * End a worker's connection. It may come back.
 *
 * @returns Whether there was one.
 */
export async function disconnectWorker(hub: SessionHub, workerId: string): Promise<boolean> {
  const socket = hub.registry.get(workerId)?.workerWs;
  if (socket === undefined) {
    return false;
  }
  const off = takeOff(hub, workerId, socket);
  socket.close?.(1000, "");
  await off;
  return true;
}
