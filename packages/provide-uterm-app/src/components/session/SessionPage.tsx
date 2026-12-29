//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect } from "react";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { useSessionStore } from "../../stores/sessionStore";
import { useTerminalStore } from "../../stores/terminalStore";
import { TerminalStatus } from "../common/TerminalStatus";
import { StatusBadge } from "../common/StatusBadge";
import { AppHeader } from "../layout/AppHeader";
import { PageShell } from "../layout/PageShell";
import { HijackHost } from "../widgets/HijackHost";
import styles from "./SessionPage.module.css";

export interface SessionPageProps {
  bootstrap: AppBootstrap;
}

function SessionStatusBar({ summary }: { summary: SessionSummary | null }) {
  return (
    <div className={styles.statusBar}>
      <TerminalStatus />
      {summary && (
        <>
          <span>·</span>
          <span className="text-mono">{summary.connectorType.toUpperCase()}</span>
          <span>·</span>
          <span>{summary.inputMode === "open" ? "Shared" : "Exclusive"}</span>
        </>
      )}
    </div>
  );
}

export function SessionPage({ bootstrap }: SessionPageProps) {
  const sessionId = bootstrap.session_id;
  if (!sessionId) throw new Error("session bootstrap missing session_id");

  const { summary, loading, error, load } = useSessionStore();
  const termError = useTerminalStore((s) => s.error);

  useEffect(() => {
    void load(sessionId);
  }, [sessionId, load]);

  return (
    <PageShell>
      <AppHeader
        bootstrap={bootstrap}
        crumbs={[{ label: summary?.displayName ?? sessionId }]}
        right={
          summary && (
            <StatusBadge tone={summary.connected ? "ok" : summary.lastError ? "error" : "neutral"}>
              {summary.connected ? "Live" : summary.lastError ? "Error" : "Stopped"}
            </StatusBadge>
          )
        }
      />

      {loading && <div className={styles.loading}>Loading session…</div>}
      {error && <div className={styles.error}>{error}</div>}
      {termError && <div className={styles.error}>{termError}</div>}

      <div className={styles.terminal}>
        <HijackHost sessionId={sessionId} surface="user" />
      </div>

      <SessionStatusBar summary={summary} />
    </PageShell>
  );
}
