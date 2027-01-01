//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { SIGN_IN_ENDED_TEXT } from "provide-uterm-frontend/connection-events";
import { useInspectStore } from "../../stores/inspectStore";
import { StatusBadge } from "../common/StatusBadge";

export const METHODS = ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

const STATUS = {
  connecting: { tone: "info", label: "Connecting…" },
  connected: { tone: "ok", label: "Connected" },
  disconnected: { tone: "error", label: "Disconnected" },
  "signed out": { tone: "error", label: SIGN_IN_ENDED_TEXT },
} as const;

interface InspectToolbarProps {
  onToggleInspect: () => void;
  onToggleIntercept: () => void;
  filteredCount: number;
}

export function InspectToolbar({ onToggleInspect, onToggleIntercept, filteredCount }: InspectToolbarProps) {
  const { methodFilter, urlFilter, inspectEnabled, interceptEnabled, wsStatus, setMethodFilter, setUrlFilter } =
    useInspectStore();

  const { tone: statusTone, label: statusLabel } = STATUS[wsStatus];

  return (
    <div style={{ display: "flex", gap: 8, alignItems: "center", padding: "8px 0", flexWrap: "wrap" }}>
      <select aria-label="HTTP method" value={methodFilter} onChange={(e) => setMethodFilter(e.target.value)} style={{ padding: "4px 8px" }}>
        <option value="">All Methods</option>
        {METHODS.map((m) => (
          <option key={m}>{m}</option>
        ))}
      </select>
      <input
        type="text"
        aria-label="Filter URL"
        placeholder="Filter URL..."
        value={urlFilter}
        onChange={(e) => setUrlFilter(e.target.value)}
        style={{ padding: "4px 8px", flex: 1, minWidth: 120 }}
      />
      <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
        {filteredCount} request{filteredCount !== 1 ? "s" : ""}
      </span>
      <button
        type="button"
        aria-pressed={inspectEnabled}
        onClick={onToggleInspect}
        style={{ padding: "4px 12px", fontWeight: inspectEnabled ? 700 : 400 }}
      >
        Inspect: {inspectEnabled ? "ON" : "OFF"}
      </button>
      <button
        type="button"
        aria-pressed={interceptEnabled}
        onClick={onToggleIntercept}
        style={{ padding: "4px 12px", fontWeight: interceptEnabled ? 700 : 400 }}
      >
        Intercept: {interceptEnabled ? "ON" : "OFF"}
      </button>
      <span role="status"><StatusBadge tone={statusTone}>{statusLabel}</StatusBadge></span>
    </div>
  );
}
