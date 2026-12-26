//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `/worker/{worker_id}/hijack/{hijack_id}/gui/vnc`: a console in somebody's browser.
 *
 * Port of the Python module `provide.uterm.server.bridge.routes.ws_gui_vnc`.
 * The browser speaks RFB, and what it may not send does not reach the console.
 * The upgrade is accepted before the caller is judged, so that a page can read
 * why it was refused.
 */

import type { Duplex } from "node:stream";
import { dialConsole } from "../gui/index.ts";
import { canInject } from "../policy/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { type ByteSource, DEFAULT_UPDATE_DRIVE_INTERVAL_S, runHumanRelay } from "../vnc/index.ts";
import { highestRole } from "./authorization.ts";
import { type AppServices, type RouteCall, refusal, type ServerFeature } from "./feature.ts";
import { graphicalTargetsOf } from "./graphical-target-routes.ts";
import { blocksPrivate } from "./gui-routes.ts";
import { lastQueryValue } from "./query-params.ts";
import { HIJACK_IN_PATH, SESSION_IN_PATH } from "./route-binding.ts";
import { type SocketConnection, type SocketHandler, WS_IDLE_TIMEOUT_S } from "./ws/connection.ts";

/** A policy decision, and come back later. */
const NOT_ALLOWED = 1008;
const TRY_AGAIN = 1013;

/** How long a console may take to accept a message, in milliseconds. */
export const CONSOLE_WRITE_TIMEOUT_MS = 10_000;

/** How long a console has to hang up when it is told goodbye, in milliseconds. */
export const CONSOLE_CLOSE_TIMEOUT_MS = 1000;

/** A character that is no byte, which a text message may hold and RFB cannot. */
const NO_BYTE = /[^\0-\xff]/;

/** Why `principal` may not have the console, or nothing. */
async function refused(
  app: AppServices,
  principal: ServerPrincipal,
  workerId: string,
  hijackId: string,
): Promise<string | undefined> {
  if (highestRole(principal) === "viewer") {
    return "insufficient privileges";
  }
  const lease = app.hub.liveLease(workerId, hijackId);
  if (lease === undefined) {
    return "invalid or expired hijack session";
  }
  if (lease.acquiredBy !== undefined && lease.acquiredBy !== principal.subject_id) {
    return "hijack lease not owned by caller";
  }
  const session = app.registry.definition(workerId);
  return session !== undefined &&
    (await app.hub.authorization.canMutateSession(principal, session, "graphical.session.attach"))
    ? undefined
    : "insufficient privileges";
}

/** What a browser sends, as the bytes they are and however it cut them up. */
function browserInput(connection: SocketConnection, complain: () => void): ByteSource {
  let parts: Buffer[] = [];
  let waiting = 0;
  return {
    async read(size) {
      while (waiting < size) {
        const message = await connection.receive(WS_IDLE_TIMEOUT_S);
        if (message === undefined) {
          break;
        }
        if (NO_BYTE.test(message)) {
          // Dropped: any guess at it would garble all that follows.
          complain();
          continue;
        }
        parts.push(Buffer.from(message, "latin1"));
        waiting += message.length;
      }
      const all = Buffer.concat(parts);
      parts = [all.subarray(size)];
      waiting = Math.max(0, waiting - size);
      return all.subarray(0, size);
    },
  };
}

/** Write to the console, and give it up when it takes too long over it. */
function consoleInput(console: Duplex): (message: Uint8Array) => Promise<void> {
  return (message) =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(
        () => console.destroy(new Error("the console has stopped reading")),
        CONSOLE_WRITE_TIMEOUT_MS,
      );
      console.write(message, (error) => {
        clearTimeout(timer);
        if (error) {
          reject(error);
        } else {
          resolve();
        }
      });
    });
}

/** Hang up once the console has what was written to it, and in any case soon. */
function hangUp(console: Duplex): void {
  if (console.closed) {
    return;
  }
  const timer = setTimeout(() => console.destroy(), CONSOLE_CLOSE_TIMEOUT_MS);
  console.once("close", () => clearTimeout(timer));
  console.end();
}

function openRelay(app: AppServices, { params, url, principal }: RouteCall): SocketHandler | Response {
  const { worker_id: workerId, hijack_id: hijackId } = params as { worker_id: string; hijack_id: string };
  if (!SESSION_IN_PATH.test(workerId) || !HIJACK_IN_PATH.test(hijackId)) {
    return refusal(422, "invalid route path parameters");
  }
  const { logger } = app.hub;
  const targetId = lastQueryValue(url.searchParams, "target_id");
  return async (connection) => {
    const reason = await refused(app, principal, workerId, hijackId);
    if (reason !== undefined) {
      logger.info({ worker_id: workerId, reason }, "gui_vnc_denied");
      connection.close(NOT_ALLOWED, reason);
      return;
    }
    let console: Duplex;
    try {
      console = await dialConsole(graphicalTargetsOf(app), principal.tenant_id, targetId, {
        blockPrivate: blocksPrivate(app),
      });
    } catch (error) {
      logger.warn(
        { worker_id: workerId, target_id: targetId, error: (error as Error).message },
        "gui_vnc_upstream_unavailable",
      );
      // Not why: it would be a way to look around the network.
      connection.close(TRY_AGAIN, "upstream unavailable");
      return;
    }
    // Whoever is relaying hears of it where the console is read and written.
    console.on("error", () => undefined);
    try {
      await runHumanRelay(
        {
          browserRead: browserInput(connection, () =>
            logger.warn({ worker_id: workerId }, "gui_vnc_text_frame_undecodable"),
          ),
          browserWrite: {
            // Fails when the browser is gone, which is how most relays end.
            write: (chunk) =>
              connection.sendBytes(chunk).catch((error: Error) => {
                throw Object.assign(error, { code: "EPIPE" });
              }),
          },
          upstreamRead: console,
          upstreamWrite: { write: consoleInput(console) },
          closeUpstream: () => hangUp(console),
        },
        {
          sessionId: workerId,
          leaseId: hijackId,
          principalId: principal.subject_id,
          principalRole: highestRole(principal),
          // Asked for every message: who has lost the lease may still look.
          canInject: (sessionId, leaseId, _principalId, role) =>
            canInject(sessionId, app.hub.liveLease(sessionId, leaseId)?.hijackId ?? "", role) === undefined,
          driveUpdateIntervalS: DEFAULT_UPDATE_DRIVE_INTERVAL_S,
          onUpstreamEof: () => connection.close(1000, "eof"),
        },
      );
    } catch (error) {
      logger.warn({ worker_id: workerId, error: (error as Error).message }, "gui_vnc_relay_error");
    }
    connection.close(1000, "eof");
  };
}

export const CONSOLE_RELAY: ServerFeature = {
  sockets: [{ template: "/worker/{worker_id}/hijack/{hijack_id}/gui/vnc", open: openRelay }],
};
