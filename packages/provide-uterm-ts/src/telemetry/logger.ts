//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { Logger as ProviderLogger } from "@provide-io/telemetry";

/** The SDK methods library code needs. Injected test doubles can implement this subset. */
export interface Logger extends Pick<ProviderLogger, "trace" | "debug" | "info" | "warn" | "error"> {
  child(bindings: Record<string, unknown>): Logger;
}

/**
 * A logger that discards everything.
 *
 * The default for library modules that accept an injectable logger. It
 * returns itself from `child`, so binding fields on a hot path costs
 * nothing.
 */
export const noopLogger: Logger = {
  trace: () => {},
  debug: () => {},
  info: () => {},
  warn: () => {},
  error: () => {},
  child: () => noopLogger,
};
