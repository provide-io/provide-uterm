//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the server does without being asked. */

import { diagnosticCode } from "../telemetry/error-code.ts";
import type { AppServices, Stop } from "./feature.ts";

/** The longest a timer of the platform waits. With more it does not wait at all. */
const MAX_TIMER_MS = 2 ** 31 - 1;

/**
 * Do `run` every `seconds`, one at a time. One that fails is logged, and the next is due as usual.
 *
 * @param run Is told by the signal that the server ends, which waits for it.
 * @param options.atOnce Do it a first time as soon as the server starts.
 */
export function every(
  name: string,
  seconds: number,
  run: (app: AppServices, stopped: AbortSignal) => Promise<void>,
  { atOnce = false }: { atOnce?: boolean } = {},
): (app: AppServices) => Stop {
  return (app) => {
    let running: Promise<void> | undefined;
    const ending = new AbortController();
    const next = () => {
      running ??= run(app, ending.signal)
        .catch((error: unknown) =>
          app.hub.logger.error({ error: diagnosticCode(error), background_task: name }, "background_service_failed"),
        )
        .finally(() => {
          running = undefined;
        });
    };
    const pause = seconds * 1000;
    const timer = setInterval(next, pause < MAX_TIMER_MS ? pause : MAX_TIMER_MS);
    if (atOnce) {
      next();
    }
    return async () => {
      clearInterval(timer);
      ending.abort();
      await running;
    };
  };
}
