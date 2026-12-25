//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Everything the server is made of beside its probes. One line for each part. */

import { APPROVALS } from "./approval-routes.ts";
import { APPROVALS_SWEEP } from "./approvals-sweep.ts";
import { AUDIT_CHAIN } from "./audit-log.ts";
import { SESSION_EVENTS } from "./event-routes.ts";
import { FANOUT } from "./fanout.ts";
import type { ServerFeature } from "./feature.ts";
import { GRAPHICAL_TARGETS } from "./graphical-target-routes.ts";
import { CONSOLES } from "./gui-routes.ts";
import { LEASES } from "./lease-routes.ts";
import { PAGES_AND_FILES } from "./page-routes.ts";
import { PRESENCE } from "./presence.ts";
import { PROFILES } from "./profile-routes.ts";
import { RECORDINGS } from "./recording-routes.ts";
import { SESSION_OUTPUT } from "./session-output-routes.ts";
import { SESSIONS } from "./session-routes.ts";
import { SESSION_WEBHOOKS } from "./session-webhooks.ts";
import { TERMINAL_SOCKETS } from "./terminal-sockets.ts";
import { VIEWERS } from "./viewer-routes.ts";
import { CONSOLE_RELAY } from "./vnc-socket.ts";
import { WORKERS } from "./worker-routes.ts";

export const FEATURES: readonly ServerFeature[] = [
  SESSIONS,
  SESSION_OUTPUT,
  SESSION_EVENTS,
  RECORDINGS,
  VIEWERS,
  LEASES,
  WORKERS,
  TERMINAL_SOCKETS,
  APPROVALS,
  APPROVALS_SWEEP,
  AUDIT_CHAIN,
  FANOUT,
  PRESENCE,
  SESSION_WEBHOOKS,
  PROFILES,
  GRAPHICAL_TARGETS,
  CONSOLES,
  CONSOLE_RELAY,
  PAGES_AND_FILES,
];
