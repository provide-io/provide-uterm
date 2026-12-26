//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Numbers that callers give.
 *
 * Port of `provide.uterm.cloudflare.api._numbers`.
 */

import { pyInt } from "../pycompat/index.ts";

/** What a number has to be within. Beyond the usual bounds neither this language nor the database counts exactly. */
export interface Bounds {
  min?: number;
  max?: number;
}

/** A value as a whole number within the bounds, or `fallback` if it is none. */
export function intOr(
  fallback: number,
  value: unknown,
  { min = Number.MIN_SAFE_INTEGER, max = Number.MAX_SAFE_INTEGER }: Bounds = {},
): number {
  return Math.max(min, Math.min(pyInt(value) ?? fallback, max));
}
