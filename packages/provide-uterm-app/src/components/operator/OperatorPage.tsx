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
import { AppHeader } from "../layout/AppHeader";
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
        crumbs={[{ label: summary?.displayName ?? sessionId }]}
        right={
          <>
            {summary && (
              <StatusBadge tone={summary.connected ? "ok" : summary.lastError ? "error" : "neutral"}>
                {summary.connected ? "Live" : summary.lastError ? "Error" : "Stopped"}
              </StatusBadge>
            )}
            {summary?.recordingEnabled && <StatusBadge tone="warning">recording</StatusBadge>}
            <button
              className={styles.toggle}
              type="button"
              aria-expanded={controlsOpen}
              aria-controls="operator-controls"
              onClick={() => setControlsOpen((open) => !open)}
            >
              Controls
            </button>
          </>
        }
      />
      {loading && <div className={styles.loading}>Loading operator workspace…</div>}
      {error && <div className={styles.error}>{error}</div>}
      {termError && <div className={styles.error}>{termError}</div>}

      <div className={styles.layout}>
        <div id="operator-controls" className={styles.sidebar} data-open={controlsOpen}>
          <OperatorSidebar sessionId={sessionId} bootstrap={bootstrap} />
        </div>
        <div className={styles.main}>
          <div className={styles.terminal}>
            <HijackHost sessionId={sessionId} surface="operator" />
          </div>
          <div className={styles.statusBar}>
            <TerminalStatus />
          </div>
        </div>
      </div>
    </PageShell>
  );
}
