//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Standalone pages have only a transport ID until session metadata arrives. */
export function sessionLabel(workerId: string): string {
  return workerId === "provide-shell" ? "ushell" : workerId;
}
