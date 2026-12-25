//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the server does without being asked. */

import type { AppServices, Stop } from "./feature.ts";

/**
 * Do `run` every `seconds`, one at a time. One that fails is logged, and the next is due as usual.
 *
 * @param run Is told by the signal that the server ends, which waits for it.
 */
export function every(
  name: string,
  seconds: number,
  run: (app: AppServices, stopped: AbortSignal) => Promise<void>,
): (app: AppServices) => Stop {
  return (app) => {
    let running: Promise<void> | undefined;
    const ending = new AbortController();
    const timer = setInterval(() => {
      running ??= run(app, ending.signal)
        .catch((error: unknown) => app.hub.logger.error({ error, name }, "background_service_failed"))
        .finally(() => {
          running = undefined;
        });
    }, seconds * 1000);
    return async () => {
      clearInterval(timer);
      ending.abort();
      await running;
    };
  };
}
