//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { validLayoutName } from "../../../../provide-uterm-frontend/src/workspace-handoff";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { panelsLink } from "../session/panelsLink";

export interface Workspace {
  name: string;
  ids: string[];
  layout?: string;
}

const terminals = new Set(["shell", "pty", "pty_capture", "ushell", "ssh", "telnet", "websocket"]);

export function liveTerminal(session: SessionSummary): boolean {
  return session.connected && session.lifecycleState === "running" && terminals.has(session.connectorType);
}

// Persist only a user-chosen label, the ordered IDs and optional layout reference.
// Reconstruct from an allowlist even when reading a previously tampered record.
function sanitize(bootstrap: AppBootstrap, entry: Partial<Workspace> | null): Workspace | undefined {
  if (!entry || !validLayoutName(entry.name)) return;
  const { name, ids, layout } = entry;
  if (!Array.isArray(ids) || ids.length < 2 || ids.length > 4 || !ids.every((id) => typeof id === "string")) return;
  if (!panelsLink(bootstrap, ids) || (layout !== undefined && !validLayoutName(layout))) return;
  return { name, ids, ...(layout ? { layout } : {}) };
}

export function workspaceKey(bootstrap: AppBootstrap) {
  return `uterm.workspaces.v1:${bootstrap.app_path}`;
}

export function readWorkspaces(bootstrap: AppBootstrap): Workspace[] {
  try {
    const raw = JSON.parse(localStorage.getItem(workspaceKey(bootstrap)) ?? "[]");
    if (!Array.isArray(raw)) return [];
    const seen = new Set<string>();
    const workspaces: Workspace[] = [];
    for (const item of raw) {
      const ws = sanitize(bootstrap, item);
      if (ws && !seen.has(ws.name)) {
        seen.add(ws.name);
        workspaces.push(ws);
      }
    }
    return workspaces;
  } catch {
    return [];
  }
}

function write(bootstrap: AppBootstrap, items: Workspace[]) {
  try {
    if (items.length) localStorage.setItem(workspaceKey(bootstrap), JSON.stringify(items));
    else localStorage.removeItem(workspaceKey(bootstrap));
  } catch {
    throw new Error("Browser storage is unavailable. You can still open terminals without saving.");
  }
  return items;
}

export function saveWorkspace(bootstrap: AppBootstrap, candidate: Workspace) {
  const workspace = sanitize(bootstrap, candidate);
  if (!workspace) throw new Error("Use a workspace name of 1 to 48 characters and two to four live terminals.");
  const previous = readWorkspaces(bootstrap);
  if (previous.some((w) => w.name.toLowerCase() === workspace.name.toLowerCase())) {
    throw new Error("A workspace already has that name. Choose another name or remove the saved workspace first.");
  }
  return write(bootstrap, [workspace, ...previous]);
}

export function forgetWorkspace(bootstrap: AppBootstrap, name: string) {
  return write(bootstrap, readWorkspaces(bootstrap).filter((w) => w.name !== name));
}
