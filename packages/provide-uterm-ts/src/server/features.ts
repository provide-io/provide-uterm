//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Everything the server is made of beside its probes. One line for each part. */

import { API_KEYS } from "./api-key-routes.ts";
import { APPROVALS } from "./approval-routes.ts";
import { APPROVALS_SWEEP } from "./approvals-sweep.ts";
import { AUDIT_CHAIN } from "./audit-log.ts";
import { BEHAVIORAL_AUDIT } from "./behavioral-audit.ts";
import { CAPTURE_STATE } from "./capture-state.ts";
import { CONTROL_PLANE } from "./control-plane.ts";
import { SESSION_EVENTS } from "./event-routes.ts";
import { FANOUT } from "./fanout.ts";
import type { ServerFeature } from "./feature.ts";
import { GATEWAYS } from "./gateways.ts";
import { GRAPHICAL_TARGETS } from "./graphical-target-routes.ts";
import { CONSOLES } from "./gui-routes.ts";
import { LEASES } from "./lease-routes.ts";
import { NODE_REGISTRY } from "./node-registry.ts";
import { OPEN_DOORS } from "./open-doors.ts";
import { OPERATIONS } from "./operations.ts";
import { PAGES_AND_FILES } from "./page-routes.ts";
import { PAM_LOGINS } from "./pam/index.ts";
import { PAM_EVENTS_OF_OTHERS } from "./pam-event-routes.ts";
import { PRESENCE } from "./presence.ts";
import { PREVIOUS_SESSIONS } from "./previous-session-routes.ts";
import { PROFILES } from "./profile-routes.ts";
import { RECORDINGS } from "./recording-routes.ts";
import { SESSION_OUTPUT } from "./session-output-routes.ts";
import { SESSIONS } from "./session-routes.ts";
import { SESSION_SWEEPS } from "./session-sweeps.ts";
import { SESSION_WEBHOOKS } from "./session-webhooks.ts";
import { SSH_KEYS } from "./ssh-key-routes.ts";
import { TELEMETRY_WEBHOOK } from "./telemetry-webhook.ts";
import { TERMINAL_SOCKETS } from "./terminal-sockets.ts";
import { TUNNELS } from "./tunnel-routes.ts";
import { TUNNEL_TOKENS } from "./tunnels.ts";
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
  GATEWAYS,
  SSH_KEYS,
  AUDIT_CHAIN,
  CONTROL_PLANE,
  TUNNEL_TOKENS,
  TUNNELS,
  // After the tokens, which go with their session.
  OPEN_DOORS,
  API_KEYS,
  BEHAVIORAL_AUDIT,
  TELEMETRY_WEBHOOK,
  NODE_REGISTRY,
  OPERATIONS,
  FANOUT,
  PRESENCE,
  SESSION_WEBHOOKS,
  CAPTURE_STATE,
  PREVIOUS_SESSIONS,
  // After those of before are back: one that is there is not taken up again.
  PAM_LOGINS,
  PAM_EVENTS_OF_OTHERS,
  SESSION_SWEEPS,
  PROFILES,
  GRAPHICAL_TARGETS,
  CONSOLES,
  CONSOLE_RELAY,
  PAGES_AND_FILES,
];
