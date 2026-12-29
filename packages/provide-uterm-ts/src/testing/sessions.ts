//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Sessions for an application that is asked about something else. */

import { SessionHub } from "../server/session-hub.ts";
import { SessionLifecycle } from "../server/session-lifecycle.ts";
import type { SessionRegistry } from "../server/session-registry.ts";
import { SessionRuntimes } from "../server/session-runtime.ts";

/** A hub, and what looks after the sessions of `registry` on it, none of which has been started. */
export function stillSessions(registry: SessionRegistry): { hub: SessionHub; sessions: SessionLifecycle } {
  const hub = new SessionHub();
  return { hub, sessions: new SessionLifecycle({ registry, hub, runtimes: new SessionRuntimes(registry, hub) }) };
}
