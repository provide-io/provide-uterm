//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { RecordingEntryView } from "../api/types";

function positionKey(session: string) {
  return `uterm.replay:${JSON.stringify([window.location.pathname, session])}`;
}

// Keep only a numeric point on this recording's clock in the current tab.
// Tails shift when new events arrive, so an array index is not a stable bookmark.
export function rememberPosition(session: string, origin: number | null, ts: number | null) {
  if (origin == null || ts == null) return;
  try {
    window.sessionStorage.setItem(positionKey(session), JSON.stringify({ origin, ts }));
  } catch {
    // Browsers may block or limit storage.
  }
}

export function resumeIndex(session: string, origin: number | null, entries: RecordingEntryView[]): number {
  const fallback = Math.max(0, entries.length - 1);
  if (origin == null) return fallback;
  try {
    const saved = JSON.parse(window.sessionStorage.getItem(positionKey(session)) ?? "null");
    if (saved?.origin !== origin || !Number.isFinite(saved.ts)) return fallback;
    const index = entries.findIndex((entry) => entry.ts === saved.ts);
    return index >= 0 ? index : fallback;
  } catch {
    return fallback;
  }
}
