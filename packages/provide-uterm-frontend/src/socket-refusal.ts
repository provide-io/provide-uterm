//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Why the server did not open the socket of a session's terminal.
 *
 * It says so in the answer to the handshake (401 or 403), which a browser keeps
 * from the page: all that the page sees is a close with 1006, just as when there
 * is no server at all. So the same person asks for the same session over HTTP.
 */

import { getLogger } from "@provide-io/telemetry";
import type { SocketCloseInfo } from "./connection-events.js";

/** What a browser calls a close that the server did not say anything of. */
const NOTHING_SAID = 1006;
const TERMINAL_URL = /^ws(s?:\/\/[^?#]*)\/ws\/browser\/([^/?#]+)\/term$/;
const ANSWER_TIMEOUT_MS = 5000;

/**
 * Answers that are about whoever asks, and that no waiting changes. A session of
 * somebody else is 404: that there is one is not for everybody to know.
 */
const REFUSALS: ReadonlySet<number> = new Set([401, 403, 404]);

/**
 * The status that the server refuses this person the session of `wsUrl` with, or
 * null when it does not, or does not say. No promise, but null at once, when
 * `wsUrl` is not one that can be asked for.
 */
export function refusalOf(wsUrl: string): Promise<number | null> | null {
  const parts = TERMINAL_URL.exec(wsUrl);
  return parts && ask(`http${parts[1]}/api/sessions/${parts[2]}`);
}

async function ask(url: string): Promise<number | null> {
  try {
    const { status } = await fetch(url, {
      cache: "no-store",
      credentials: "include",
      redirect: "manual",
      signal: AbortSignal.timeout(ANSWER_TIMEOUT_MS),
    });
    return REFUSALS.has(status) ? status : null;
  } catch {
    getLogger("provide.uterm.frontend").debug({}, "uterm: nobody says why the socket was not opened");
    return null;
  }
}

/**
 * Call `then` with the refusal behind the end of a socket: later, when the
 * server has to be asked, and otherwise at once with null.
 */
export function whenClosed(
  wsUrl: string,
  { code }: SocketCloseInfo,
  wasOpen: boolean,
  then: (status: number | null) => void,
): void {
  const asking = wasOpen || code !== NOTHING_SAID ? null : refusalOf(wsUrl);
  if (asking) void asking.then(then);
  else then(null);
}
