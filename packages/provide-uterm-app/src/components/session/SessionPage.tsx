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
import { SessionMenu } from "../session/SessionMenu";
import { AppHeader } from "../layout/AppHeader";
import { PageTitle } from "../layout/PageTitle";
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
          <span>{summary.inputMode === "open" ? "Shared input" : "One person types at a time"}</span>
          {summary.recordingEnabled && <StatusBadge tone="warning">recording</StatusBadge>}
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
        crumbs={[{
          label: summary?.displayName ?? sessionId,
          content: <SessionMenu bootstrap={bootstrap} sessionId={sessionId} summary={summary} />,
        }]}
      />

      <main id="ut-main" tabIndex={-1} style={{ display: "flex", flex: 1, minHeight: 0, flexDirection: "column" }}>
        <PageTitle>Terminal · {summary?.displayName ?? sessionId}</PageTitle>
        {loading && <div role="status" className={styles.loading}>Loading session…</div>}
        {error && <div role="alert" className={styles.error}>{error} <button type="button" disabled={loading} onClick={() => void load(sessionId)}>Retry</button></div>}
        {termError && <div role="alert" className={styles.error}>{termError}</div>}

        <div className={styles.terminal} data-testid="terminal-surface">
          <HijackHost sessionId={sessionId} surface="user" />
        </div>

        <SessionStatusBar summary={summary} />
      </main>
    </PageShell>
  );
}
