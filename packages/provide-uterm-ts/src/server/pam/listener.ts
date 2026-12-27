//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The Unix socket that `pam_uterm.so` tells of logins.
 *
 * Port of `PamNotifyListener` in `provide.uterm.pty.pam_listener`. The runtime
 * does not say who is at the other end of a Unix socket, so the permissions of
 * this one are what keeps others from it: only the server's own user and root
 * can connect.
 */

import type { Socket } from "node:net";
import {
  MAX_PAM_LINE,
  PAM_SOCKET_MODE,
  type PamEvent,
  pamLineAcceptable,
  parsePamEvent,
} from "../../pty/pam-events.ts";
import { diagnosticCode } from "../../telemetry/error-code.ts";
import type { Logger } from "../../telemetry/index.ts";
import { ByteReader, within } from "../connect/byte-reader.ts";
import { UnixServer } from "../connect/unix-server.ts";
import type { Stop } from "../feature.ts";

/** How many senders may be connected at once. Each is for as long as it takes to write a line. */
const MAX_CONNECTIONS = 256;

/** How long a sender may take over a line. */
export const LINE_TIMEOUT_MS = 5000;

/** How much of a line is looked for its end. A sender that goes on past that writes none. */
export const MAX_UNENDED_BYTES = 4 * MAX_PAM_LINE;

const NEWLINE = 0x0a;

/** The lines a sender writes, without their ends, until it stops or takes too long. */
async function* linesFrom(socket: Socket, logger: Logger): AsyncGenerator<Uint8Array> {
  const reader = new ByteReader(socket);
  let rest = Buffer.alloc(0);
  let deadline = performance.now() + LINE_TIMEOUT_MS;
  for (;;) {
    const end = rest.indexOf(NEWLINE);
    if (end >= 0) {
      const line = rest.subarray(0, end);
      rest = rest.subarray(end + 1);
      yield line;
      deadline = performance.now() + LINE_TIMEOUT_MS;
      continue;
    }
    if (rest.length > MAX_UNENDED_BYTES) {
      logger.warn({ bytes: rest.length }, "pam_notify_endless_line");
      return;
    }
    const more = await within(reader.take(MAX_UNENDED_BYTES), deadline - performance.now());
    if (more === undefined) {
      logger.warn({}, "pam_notify_line_timeout");
      return;
    }
    if (more.length === 0) {
      if (rest.length > 0) {
        yield rest;
      }
      return;
    }
    rest = Buffer.concat([rest, more]);
  }
}

/** Hand every event of one sender to `handle`, one after the other. A bad line or a fault costs no other. */
async function serve(socket: Socket, handle: (event: PamEvent) => Promise<void>, logger: Logger): Promise<void> {
  for await (const line of linesFrom(socket, logger)) {
    if (!pamLineAcceptable(line)) {
      logger.warn({ bytes: line.length }, "pam_notify_oversized_line");
      continue;
    }
    const event = parsePamEvent(line);
    if (event === undefined) {
      // Not what it says: nobody knows whose word that is.
      logger.warn({ bytes: line.length }, "pam_notify_bad_line");
      continue;
    }
    try {
      await handle(event);
    } catch (error) {
      logger.error(
        { error: diagnosticCode(error), event: event.event, username: event.username },
        "pam_notify_handler_failed",
      );
    }
  }
}

/**
 * Listen for logins at `path`.
 *
 * @returns What ends it: it hears no more, and what it has heard is dealt with.
 * @throws {Error} When the path is not one, or something else is there.
 */
export async function listenForLogins(
  path: string,
  handle: (event: PamEvent) => Promise<void>,
  logger: Logger,
): Promise<Stop> {
  const serving = new Set<Promise<void>>();
  const server = await UnixServer.listen(path, {
    mode: PAM_SOCKET_MODE,
    maxConnections: MAX_CONNECTIONS,
    onConnection: (socket) => {
      const served = serve(socket, handle, logger)
        // Broken off by the sender.
        .catch(() => undefined)
        .finally(() => {
          socket.destroy();
          serving.delete(served);
        });
      serving.add(served);
    },
  });
  return async () => {
    await server.close();
    await Promise.all(serving);
  };
}
