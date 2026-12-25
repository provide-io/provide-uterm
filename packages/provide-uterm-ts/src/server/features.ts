//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Everything the server is made of beside the shared session routes. One line for each part. */

import { APPROVALS_SWEEP } from "./approvals-sweep.ts";
import type { ServerFeature } from "./feature.ts";
import { TERMINAL_SOCKETS } from "./terminal-sockets.ts";

export const FEATURES: readonly ServerFeature[] = [TERMINAL_SOCKETS, APPROVALS_SWEEP];
