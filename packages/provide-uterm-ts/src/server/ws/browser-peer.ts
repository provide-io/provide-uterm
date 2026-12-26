//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A browser as the hub holds it: its connection, and who is behind it. */

import { encodeControlFrame } from "../../control-channel/index.ts";
import { makeErrorFrame } from "../../frames/index.ts";
import { pyJsonDumps } from "../../pycompat/index.ts";
import { hashToken, type ServerPrincipal } from "../../serverauth/index.ts";
import { isOnlyALink } from "../authorization-service.ts";
import type { Visitor } from "../withdrawal.ts";
import type { BrowserConnection } from "./browser-outbox.ts";

/**
 * Whom a resume token is given to, or shown by: the person or, of somebody who did not sign in, their link.
 *
 * Written as the reference writes it, for both read one database.
 */
export function holderOf({ principal, share }: Visitor): string {
  const { claims, tenant_id, subject_id } = principal;
  const holder = isOnlyALink(principal)
    ? // Present with the principal of a link.
      ["link", hashToken((share as { token: string }).token)]
    : [claims.iss ?? null, tenant_id, subject_id];
  return pyJsonDumps(holder, { separators: [", ", ": "] });
}

/** One browser of one session. The object itself is its identity in the hub. */
export class BrowserPeer {
  readonly principal: ServerPrincipal;
  /** Whom its resume tokens are given to. */
  readonly holder: string;
  /** Where it connected from, when the runtime can tell. */
  readonly clientAddress: string | undefined;
  /** Where the hub reads whose connections it counts. */
  readonly state: { readonly utermPrincipal: { readonly subjectId: string; readonly tenantId: string | null } };
  /** Whether it is there to watch a public session of a tenant that its person is not of. */
  readonly onlyWatches: boolean;
  readonly #connection: BrowserConnection;

  constructor(connection: BrowserConnection, visitor: Visitor, clientAddress?: string, onlyWatches = false) {
    const { principal } = visitor;
    this.#connection = connection;
    this.holder = holderOf(visitor);
    this.principal = principal;
    this.clientAddress = clientAddress;
    this.state = { utermPrincipal: { subjectId: principal.subject_id, tenantId: principal.tenant_id } };
    this.onlyWatches = onlyWatches;
  }

  /** Write one encoded message. */
  sendText(payload: string): Promise<void> {
    return this.#connection.sendText(payload);
  }

  /** Send one control frame to this browser alone. */
  tell(frame: object): Promise<void> {
    return this.#connection.sendText(encodeControlFrame(frame as Record<string, unknown>));
  }

  /** Tell this browser alone what went wrong. */
  complain(message: string): Promise<void> {
    return this.tell(makeErrorFrame(message));
  }

  close(code: number, reason: string): void {
    this.#connection.close(code, reason);
  }
}
