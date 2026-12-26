//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A browser as the hub holds it: its connection, and who is behind it. */

import { encodeControlFrame } from "../../control-channel/index.ts";
import { makeErrorFrame } from "../../frames/index.ts";
import type { ServerPrincipal } from "../../serverauth/index.ts";
import type { BrowserConnection } from "./browser-outbox.ts";

/** One browser of one session. The object itself is its identity in the hub. */
export class BrowserPeer {
  readonly principal: ServerPrincipal;
  /** Where it connected from, when the runtime can tell. */
  readonly clientAddress: string | undefined;
  /** Where the hub reads whose connections it counts. */
  readonly state: { readonly utermPrincipal: { readonly subjectId: string; readonly tenantId: string | null } };
  /** Whether it is there to watch a public session of a tenant that its person is not of. */
  readonly onlyWatches: boolean;
  readonly #connection: BrowserConnection;

  constructor(connection: BrowserConnection, principal: ServerPrincipal, clientAddress?: string, onlyWatches = false) {
    this.#connection = connection;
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
