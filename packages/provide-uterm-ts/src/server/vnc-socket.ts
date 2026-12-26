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
import { identityOf } from "../auth/tenancy.ts";
import { CAP_GRAPHICAL_ATTACH, dialConsole } from "../gui/index.ts";
import { canInject } from "../policy/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { type ByteSource, DEFAULT_UPDATE_DRIVE_INTERVAL_S, runHumanRelay } from "../vnc/index.ts";
import { highestRole } from "./authorization.ts";
import { type AppServices, perApp, type RouteCall, refusal, type ServerFeature } from "./feature.ts";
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

/** How long a console may take to close once it was told that nobody is there, in milliseconds. */
export const CONSOLE_CLOSE_TIMEOUT_MS = 1000;

/** A character that is no byte, which a text message may hold and RFB cannot. */
const NO_BYTE = /[^\0-\xff]/;

/** What closes each open page, by its session. */
const pagesOf = perApp(() => new Map<string, Set<() => void>>());

/** Call `end` if the session goes, until what this returns is called. */
function untilSessionEnds(app: AppServices, sessionId: string, end: () => void): () => void {
  const pages = pagesOf(app);
  const open = pages.get(sessionId) ?? new Set();
  pages.set(sessionId, open.add(end));
  return () => {
    open.delete(end);
    if (open.size === 0) {
      pages.delete(sessionId);
    }
  };
}

const INSUFFICIENT = "insufficient privileges";

/**
 * Whether `principal` may attach a console to the session: what `POST gui/attach`
 * asks. The right to consoles is the caller's own; the terminal, which a console
 * is part of, a control link drives too.
 */
async function mayAttach({ hub, registry }: AppServices, principal: ServerPrincipal, workerId: string) {
  const session = registry.definition(workerId);
  return (
    session !== undefined &&
    (await hub.authorization.hasCapability(principal, CAP_GRAPHICAL_ATTACH)) &&
    (await hub.authorization.canDriveSession(principal, session, "session.control.hijack"))
  );
}

/** Why `principal` may not have the console, or nothing. */
async function refused(
  app: AppServices,
  principal: ServerPrincipal,
  workerId: string,
  hijackId: string,
): Promise<string | undefined> {
  if (highestRole(principal) === "viewer") {
    return INSUFFICIENT;
  }
  const lease = app.hub.liveLease(workerId, hijackId);
  if (lease === undefined) {
    return "invalid or expired hijack session";
  }
  if (lease.acquiredBy !== undefined && lease.acquiredBy !== identityOf(principal)) {
    return "hijack lease not owned by caller";
  }
  // The lease does not stand for the rights: it outlives the one that it was taken by.
  return (await mayAttach(app, principal, workerId)) ? undefined : INSUFFICIENT;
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

/**
 * Close the way to the console, after all that was written to it.
 *
 * It is told that nothing more comes, and may finish drawing. One that is
 * destroyed while it draws is reset, and may then lose what it was sent last:
 * that the keys were let go.
 */
function hangUp(console: Duplex): void {
  if (console.destroyed) {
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
  const relay: SocketHandler = async (connection) => {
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
          // The end of the page is not yet that of the console.
          upstreamRead: console.iterator({ destroyOnReturn: false }),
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
    // Nobody looks at what it still draws, but it has to be read.
    console.resume();
    connection.close(1000, "eof");
  };
  return async (connection, gone) => {
    // The relay ends with the page it is for.
    const stay = untilSessionEnds(app, workerId, () => connection.close(1000, "session ended"));
    try {
      await relay(connection, gone);
    } finally {
      stay();
    }
  };
}

export const CONSOLE_RELAY: ServerFeature = {
  sockets: [{ template: "/worker/{worker_id}/hijack/{hijack_id}/gui/vnc", open: openRelay }],
  install(app) {
    app.sessions.onRemoved.push((sessionId) => {
      for (const end of [...(pagesOf(app).get(sessionId) ?? [])]) {
        end();
      }
    });
  },
};
