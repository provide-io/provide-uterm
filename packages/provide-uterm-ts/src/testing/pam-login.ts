//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Logins as `pam_uterm.so` tells of them. */

import { once } from "node:events";
import { connect } from "node:net";
import type { PamEvent } from "../pty/index.ts";
import { writeAll } from "../server/connect/byte-reader.ts";

/** An event, as it is once it has been read. */
export function pamEvent(changes: Partial<PamEvent> = {}): PamEvent {
  return {
    event: "open",
    username: "ada",
    tty: "/dev/pts/3",
    pid: 7,
    mode: "notify",
    captureSocket: undefined,
    sshAuthInfo: undefined,
    startTicks: undefined,
    ...changes,
  };
}

/** Write lines to a notify socket, and hang up. */
export async function notify(path: string, ...lines: (string | Record<string, unknown>)[]): Promise<void> {
  const socket = connect({ path });
  socket.on("error", () => undefined);
  await once(socket, "connect");
  await writeAll(
    socket,
    Buffer.from(lines.map((line) => `${typeof line === "string" ? line : JSON.stringify(line)}\n`).join("")),
  );
  socket.end();
  socket.resume();
  await once(socket, "close");
}
