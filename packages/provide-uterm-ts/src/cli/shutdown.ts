//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** When a command that runs until it is stopped is. */

/** Resolves with the first signal that asks this process to stop. A second one is not held back. */
export function shutdownSignal(source: NodeJS.EventEmitter = process): Promise<void> {
  return new Promise((resolve) => {
    const done = () => {
      source.off("SIGINT", done);
      source.off("SIGTERM", done);
      resolve();
    };
    source.on("SIGINT", done);
    source.on("SIGTERM", done);
  });
}
