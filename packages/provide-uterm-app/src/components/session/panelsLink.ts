//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { AppBootstrap } from "../../api/types";

/** Never disclose even a session identifier to a cross-origin asset host. */
export function panelsLink(bootstrap: AppBootstrap, sessionId: string | readonly string[]): string | undefined {
  const ids = typeof sessionId === "string" ? [sessionId] : sessionId;
  if (!ids.length || ids.length > 4 || new Set(ids).size !== ids.length) return;
  if (ids.some((id) => !/^[A-Za-z0-9_-]{1,64}$/.test(id))) return;
  const base = bootstrap.assets_path;
  if (!base.startsWith("/") || /^\/\//.test(base) || /[\\?#\s]/.test(base)) return;
  const arrangement = ids.length > 2 ? "&arrange=grid" : "";
  return `${base.replace(/\/$/, "")}/panels.html?term=${ids.join(",")}&fill=terminal${arrangement}`;
}
