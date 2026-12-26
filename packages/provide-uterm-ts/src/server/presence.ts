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
import { AdvisoryTurn } from "./advisory-turn.ts";
import type { AppServices, ServerFeature } from "./feature.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

/** The messages that are about whoever sends them, and not about the terminal. */
const PRESENCE_MESSAGES: ReadonlySet<unknown> = new Set([MSG_PRESENCE_UPDATE, MSG_QUEUED_INPUT, MSG_CONTROL_REQUEST]);

function install({ hub, registry, testMode }: AppServices): void {
  const presence = new DeckMuxPresence({
    broadcast: (workerId, message) => hub.router.broadcast(workerId, message),
  });
  /** Who a browser is to the others. On a test server everybody is the same admin, so there each is somebody else. */
  const shownAs = ({ principal }: BrowserPeer): DeckMuxPrincipal | undefined =>
    testMode === true ? undefined : { tenantId: principal.tenant_id, subjectId: principal.subject_id };

  const turns = new Map<string, AdvisoryTurn>();
  // Workers with no definition have always offered presence. Configured sessions opt in.
  const enabled = (name: string) => {
    const session = registry.definition(name);
    return !session || session.presence === true;
  };
  hub.presenceEnabled = enabled;
  hub.resetTurn = (name) => turns.get(name)?.reset();
  hub.browserJoinHooks.push(async ({ workerId, peer }, role) => {
    if (peer.onlyWatches || !enabled(workerId)) return;
    const session = registry.definition(workerId);
    const turn = turns.get(workerId) ?? new AdvisoryTurn(hub, workerId, presence.getPresenceStore(workerId), session);
    turns.set(workerId, turn);
    const settings = session && {
      auto_transfer_idle_s: session.auto_transfer_idle_s,
      keystroke_queue: session.keystroke_queue,
      keystroke_replay_confirm: session.keystroke_replay_confirm,
    };
    const sync = await presence.onBrowserConnect(workerId, peer, role, shownAs(peer), settings);
    turn.peers.set(peer, sync.your_id as string);
    await peer.tell(sync);
  });
  hub.browserMessageHooks.push(async ({ workerId, peer }, message) => {
    const turn = turns.get(workerId);
    if (message.type === "input") turn?.activity(peer);
    if (!PRESENCE_MESSAGES.has(message.type)) return false;
    if (turn?.peers.has(peer) && enabled(workerId)) {
      if (message.type === MSG_PRESENCE_UPDATE) {
        if (message.typing === true) turn.activity(peer);
        await presence.handleMessage(workerId, peer, message, shownAs(peer));
      } else await turn.handle(peer, message);
    }
    return true;
  });
  hub.browserLeaveHooks.push(async ({ workerId, peer }) => {
    const turn = turns.get(workerId);
    if (!turn) return;
    turn.leave(peer);
    if (!turn.peers.size) {
      turn.reset();
      turns.delete(workerId);
    }
    await presence.onBrowserDisconnect(workerId, peer);
  });
}

export const PRESENCE: ServerFeature = { install };
