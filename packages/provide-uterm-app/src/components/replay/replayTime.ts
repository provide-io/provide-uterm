//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Recording timestamps are Unix seconds. Round before splitting into fields
// so 59.9999 seconds carries into the next minute instead of showing .1000.
export function formatElapsed(ts: number | null, origin: number | null): string {
  if (ts === null || origin === null) return "—";
  const millis = Math.round(Math.max(0, ts - origin) * 1000);
  if (!Number.isFinite(millis)) return "—";
  const seconds = Math.floor(millis / 1000);
  const h = Math.floor(seconds / 3600);
  const m = String(Math.floor(seconds / 60) % 60).padStart(2, "0");
  const s = String(seconds % 60).padStart(2, "0");
  return `${h}:${m}:${s}.${String(millis % 1000).padStart(3, "0")}`;
}
