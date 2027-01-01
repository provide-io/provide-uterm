//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useState } from "react";
import type { AppBootstrap } from "../../api/types";
import { useSessionStore } from "../../stores/sessionStore";
import { useTerminalStore } from "../../stores/terminalStore";
import { TerminalStatus } from "../common/TerminalStatus";
import { StatusBadge } from "../common/StatusBadge";
import { SessionMenu } from "../session/SessionMenu";
import { AppHeader } from "../layout/AppHeader";
import { PageTitle } from "../layout/PageTitle";
import { PageShell } from "../layout/PageShell";
import { HijackHost } from "../widgets/HijackHost";
import styles from "./OperatorPage.module.css";
import { OperatorSidebar } from "./OperatorSidebar";

interface OperatorPageProps {
  bootstrap: AppBootstrap;
}

export function OperatorPage({ bootstrap }: OperatorPageProps) {
  const sessionId = bootstrap.session_id;
  if (!sessionId) throw new Error("operator bootstrap missing session_id");

  const { summary, loading, error, load } = useSessionStore();
  const [controlsOpen, setControlsOpen] = useState(false);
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
        right={
          <button
            className={styles.toggle}
            type="button"
            aria-expanded={controlsOpen}
            aria-controls="operator-controls"
            onClick={() => setControlsOpen((open) => !open)}
          >
            Controls
          </button>
        }
      />
      <main id="ut-main" tabIndex={-1} style={{ display: "flex", flex: 1, minHeight: 0, flexDirection: "column" }}>
        <PageTitle>Manage terminal · {summary?.displayName ?? sessionId}</PageTitle>
        {loading && <div role="status" className={styles.loading}>Loading operator workspace…</div>}
        {error && <div role="alert" className={styles.error}>{error} <button type="button" disabled={loading} onClick={() => void load(sessionId)}>Retry</button></div>}
        {termError && <div role="alert" className={styles.error}>{termError}</div>}

        <div className={styles.layout}>
          <aside aria-label="Session controls" id="operator-controls" className={styles.sidebar} data-open={controlsOpen}>
            <OperatorSidebar sessionId={sessionId} bootstrap={bootstrap} />
          </aside>
          <div className={styles.main}>
            <div className={styles.terminal} data-testid="terminal-surface">
              <HijackHost sessionId={sessionId} surface="operator" />
            </div>
            <div className={styles.statusBar}>
              <TerminalStatus />
              {summary?.recordingEnabled && <StatusBadge tone="warning">recording</StatusBadge>}
            </div>
          </div>
        </div>
      </main>
    </PageShell>
  );
}
