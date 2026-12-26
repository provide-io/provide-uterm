//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * DeckMux: the browsers of a session see each other, and who of them drives.
 *
 * What it does is `../deckmux`; here it is told who comes, goes and says what.
 */

import {
  DeckMuxPresence,
  type DeckMuxPrincipal,
  MSG_CONTROL_REQUEST,
  MSG_PRESENCE_UPDATE,
  MSG_QUEUED_INPUT,
} from "../deckmux/index.ts";
import type { AppServices, ServerFeature } from "./feature.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

/** The messages that are about whoever sends them, and not about the terminal. */
const PRESENCE_MESSAGES: ReadonlySet<unknown> = new Set([MSG_PRESENCE_UPDATE, MSG_QUEUED_INPUT, MSG_CONTROL_REQUEST]);

function install({ hub, testMode, clock }: AppServices): void {
  const presence = new DeckMuxPresence(
    { broadcast: (workerId, message) => hub.router.broadcast(workerId, message) },
    { now: clock },
  );
  /** Who a browser is to the others. On a test server everybody is the same admin, so there each is somebody else. */
  const shownAs = ({ principal }: BrowserPeer): DeckMuxPrincipal | undefined =>
    testMode === true ? undefined : { tenantId: principal.tenant_id, subjectId: principal.subject_id };

  hub.offers.presence_enabled = true;
  hub.browserJoinHooks.push(async ({ workerId, peer }, role) => {
    if (peer.onlyWatches) {
      return;
    }
    await peer.tell(await presence.onBrowserConnect(workerId, peer, role, shownAs(peer)));
  });
  hub.browserMessageHooks.push(async ({ workerId, peer }, message) => {
    if (!PRESENCE_MESSAGES.has(message.type)) {
      return false;
    }
    if (!peer.onlyWatches) {
      await presence.handleMessage(workerId, peer, message, shownAs(peer));
    }
    return true;
  });
  hub.browserLeaveHooks.push(({ workerId, peer }) => presence.onBrowserDisconnect(workerId, peer));
}

export const PRESENCE: ServerFeature = { install };
