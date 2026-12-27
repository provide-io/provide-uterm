//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, onTestFinished } from "vitest";
import type { BootstrappedServer } from "../server/bootstrap.ts";

/** Own the configured session for the lifetime of a route test. */
export async function startRouteSessions({ registry, runtimes }: BootstrappedServer): Promise<void> {
  onTestFinished(async () => {
    await runtimes.stopAll();
    for (const session of registry.statuses()) {
      expect(session.lifecycle_state, session.session_id).toBe("stopped");
    }
  });
  await runtimes.startAutoStart();
}
