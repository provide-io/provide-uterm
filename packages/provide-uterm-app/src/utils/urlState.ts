//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

export function getQueryParam(key: string): string | null {
  return new URLSearchParams(window.location.search).get(key);
}

export function replaceQueryParams(updates: Record<string, string | null>): void {
  const url = new URL(window.location.href);
  let changed = false;
  for (const [key, val] of Object.entries(updates)) {
    const current = url.searchParams.get(key);
    if (val === null || val === "") {
      if (current !== null) {
        url.searchParams.delete(key);
        changed = true;
      }
    } else if (current !== val) {
      url.searchParams.set(key, val);
      changed = true;
    }
  }
  if (changed) {
    const search = url.searchParams.toString();
    const next = `${url.pathname}${search ? `?${search}` : ""}${url.hash}`;
    window.history.replaceState(window.history.state, "", next);
  }
}
