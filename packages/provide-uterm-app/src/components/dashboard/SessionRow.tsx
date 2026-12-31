//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useId, useState } from "react";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { useConfirmationFocus } from "../common/useConfirmationFocus";
import { StatusBadge } from "../common/StatusBadge";
import styles from "./SessionRow.module.css";

interface SessionRowProps {
  session: SessionSummary;
  bootstrap: AppBootstrap;
}

export function SessionRow({ session, bootstrap }: SessionRowProps) {
  const restart = useDashboardStore((s) => s.restart);
  const [confirm, setConfirm] = useState(false);
  const warning = useId();
  const { trigger, cancel } = useConfirmationFocus(confirm);
  const id = encodeURIComponent(session.sessionId);
  const view = `${bootstrap.app_path}/session/${id}`;
  const manage = `${bootstrap.app_path}/operator/${id}`;
  const hasError = session.lastError !== null;
  const name = session.displayName || session.sessionId;
  const dotColor = hasError
    ? "var(--danger)"
    : session.connected
      ? "var(--success)"
      : "var(--text-tertiary)";

  function cancelOnEscape(event: React.KeyboardEvent<HTMLButtonElement>) {
    if (event.key === "Escape" && confirm) setConfirm(false);
  }

  return (
    <div className={styles.row} data-dimmed={!session.connected && !hasError ? "" : undefined}>
      <div
        className={styles.dot}
        style={{
          background: dotColor,
          boxShadow: session.connected || hasError ? `0 0 6px ${dotColor}` : undefined,
        }}
      />
      <div className={styles.info}>
        <div className={styles.nameRow}>
          <a className={styles.name} href={session.connected ? view : manage}>{name}</a>
          <StatusBadge tone={hasError ? "error" : session.connected ? "ok" : "neutral"}>
            {hasError ? "Error" : session.connected ? "Live" : "Stopped"}
          </StatusBadge>
          <StatusBadge tone="neutral">{session.connectorType}</StatusBadge>
          {session.recordingEnabled && <StatusBadge tone="warning">Recording</StatusBadge>}
          {session.visibility !== "public" && <StatusBadge tone="neutral">{session.visibility}</StatusBadge>}
        </div>
        <div className={styles.meta}>
          {session.connected
            ? session.inputMode === "open" ? "Shared input" : "One person types at a time"
            : !hasError && "Restart to reconnect"}
          {hasError && `${session.connected ? " · " : ""}${session.lastError}`}
        </div>
      </div>
      <div className={styles.actions}>
        {confirm ? (
          <>
            <span id={warning}>Restart {name}? This interrupts the session.</span>
            <button ref={cancel} type="button" onKeyDown={cancelOnEscape} aria-describedby={warning} onClick={() => setConfirm(false)}>Cancel</button>
            <button type="button" onKeyDown={cancelOnEscape} aria-describedby={warning} className="btn-danger" onClick={() => {
              setConfirm(false);
              void restart(session.sessionId);
            }}>Confirm restart</button>
          </>
        ) : (
          <>
            {session.connected && (
              <a className="action-link" href={view} aria-label={`Open ${name}`} data-command={`Open ${name}`}>Open</a>
            )}
            <a className="action-link" href={manage} aria-label={`Manage ${name}`} data-command={`Manage ${name}`}>Manage</a>
            {session.recordingAvailable && (
              <a className="action-link" href={`${bootstrap.app_path}/replay/${id}`}
                aria-label={`Replay ${name}`} data-command={`Replay ${name}`}>Replay</a>
            )}
            <button type="button" ref={trigger} aria-label={`Restart ${name}`} className="btn-sm" onClick={() => setConfirm(true)}>Restart</button>
          </>
        )}
      </div>
    </div>
  );
}
