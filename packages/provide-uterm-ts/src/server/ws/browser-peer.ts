//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A browser as the hub holds it: its connection, and who is behind it. */

import { encodeControlFrame } from "../../control-channel/index.ts";
import { makeErrorFrame } from "../../frames/index.ts";
import type { BrowserRole } from "../../hub/index.ts";
import type { ServerPrincipal } from "../../serverauth/index.ts";
import { isAdmin } from "../authorization.ts";
import type { SocketConnection } from "./connection.ts";

/** One browser of one session. The object itself is its identity in the hub. */
export class BrowserPeer {
  readonly principal: ServerPrincipal;
  /** Where it connected from, when the runtime can tell. */
  readonly clientAddress: string | undefined;
  /** Where the hub reads whose connections it counts. */
  readonly state: { readonly utermPrincipal: { readonly subjectId: string } };
  readonly #connection: SocketConnection;

  constructor(connection: SocketConnection, principal: ServerPrincipal, clientAddress?: string) {
    this.#connection = connection;
    this.principal = principal;
    this.clientAddress = clientAddress;
    this.state = { utermPrincipal: { subjectId: principal.subject_id } };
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

  /**
   * Whether this browser may decide about held commands, in the role it has here.
   *
   * As the approval routes have it: an admin of the one session, by a share
   * link say, is not one of them.
   */
  decides(role: BrowserRole | undefined): boolean {
    return role === "admin" && isAdmin(this.principal);
  }
}
