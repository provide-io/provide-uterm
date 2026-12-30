//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useTerminalStore } from "../../stores/terminalStore";

export function TerminalStatus() {
  const status = useTerminalStore((s) => s.connectionStatus);
  const connected = status === "connected";
  const cols = useTerminalStore((s) => s.cols);
  const rows = useTerminalStore((s) => s.rows);
  return (
    <>
      <div
        className="status-dot"
        style={{
          background: connected ? "var(--success)" : "var(--text-tertiary)",
          boxShadow: connected ? "0 0 4px var(--success)" : undefined,
        }}
      />
      <span role="status">{connected ? "Connected" : status === "connecting" ? "Connecting…" : "Disconnected"}</span>
      {cols > 0 && rows > 0 && (
        <>
          <span>·</span>
          <span style={{ fontFamily: "var(--font-mono)" }}>
            {cols}×{rows}
          </span>
        </>
      )}
    </>
  );
}
