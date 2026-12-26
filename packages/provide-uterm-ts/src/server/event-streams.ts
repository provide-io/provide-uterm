//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The event streams and long polls that are open: how many each caller has, and
 * which of them end when a share viewer's access is taken back.
 */

import { identityOf } from "../auth/tenancy.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { isShareViewer } from "./viewer-revocation.ts";

/** One open stream. */
export interface OpenStream {
  /** Aborted when its reader may not read on. */
  readonly revoked: AbortSignal;
  /** It is not open any more. */
  close(): void;
}

/** A long poll is answered in its own time, with a refusal if need be. */
type Kind = "poll" | "stream";

/** Those of one application. */
export class EventStreams {
  readonly #maxPerSubject: number;
  readonly #open = new Set<{ principal: ServerPrincipal; sessionId: string; kind: Kind; end: AbortController }>();

  constructor(maxPerSubject: number) {
    this.#maxPerSubject = maxPerSubject;
  }

  /** Count one more against its reader, or nothing when it has as many as it may. */
  open(principal: ServerPrincipal, sessionId: string, kind: Kind): OpenStream | undefined {
    const held = [...this.#open].filter((one) => identityOf(one.principal) === identityOf(principal));
    if (held.length >= this.#maxPerSubject) {
      return undefined;
    }
    const stream = { principal, sessionId, kind, end: new AbortController() };
    this.#open.add(stream);
    return { revoked: stream.end.signal, close: () => void this.#open.delete(stream) };
  }

  /** End the streams of a session's share viewers whom `refused` names, and say how many there were. */
  revoke(sessionId: string, refused: (principal: ServerPrincipal) => boolean): number {
    const ended = [...this.#open].filter(
      (one) =>
        one.kind === "stream" &&
        one.sessionId === sessionId &&
        !one.end.signal.aborted &&
        isShareViewer(one.principal, sessionId) &&
        refused(one.principal),
    );
    for (const { end } of ended) {
      end.abort();
    }
    return ended.length;
  }
}
