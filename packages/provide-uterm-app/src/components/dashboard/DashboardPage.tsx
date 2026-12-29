//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect } from "react";
import type { AppBootstrap } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { FilterInput } from "../common/FilterInput";
import { MetricCard } from "../common/MetricCard";
import { AppHeader } from "../layout/AppHeader";
import { PageShell } from "../layout/PageShell";
import { SessionList } from "./SessionList";
import styles from "./DashboardPage.module.css";

interface DashboardPageProps {
  bootstrap: AppBootstrap;
}

export function DashboardPage({ bootstrap }: DashboardPageProps) {
  const { sessions, filter, loading, error, setFilter, refresh } = useDashboardStore();

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const live = sessions.filter((s) => s.connected && s.lifecycleState === "running");
  const errors = sessions.filter((s) => s.lifecycleState === "error" || s.lastError !== null);
  const recording = sessions.filter((s) => s.recordingEnabled);

  return (
    <PageShell>
      <AppHeader
        bootstrap={bootstrap}
        right={
          <>
            {bootstrap.ssh_keys && (
              <a href={`${bootstrap.app_path}/ssh-keys`} className="action-link">
                SSH keys
              </a>
            )}
            <a href={`${bootstrap.app_path}/connect`} className="action-link btn-primary">
              Quick connect
            </a>
          </>
        }
      />
      <div className={styles.content}>
        <div className={styles.headerRow}>
          <h1 className={styles.title}>Session overview</h1>
          <button type="button" onClick={() => void refresh()} disabled={loading}>
            {loading ? "Loading…" : "Refresh"}
          </button>
        </div>

        {error && <div className={styles.error}>{error}</div>}

        <div className={styles.metricGrid}>
          <MetricCard label="Sessions" value={sessions.length} />
          <MetricCard label="Live" value={live.length} color="var(--success)" />
          <MetricCard label="Errors" value={errors.length} color={errors.length ? "var(--danger)" : undefined} />
          <MetricCard label="Recording" value={recording.length} />
        </div>

        <div className={styles.listHeader}>
          <h2>Sessions</h2>
          <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>sorted by status</span>
          <div className="flex-spacer" />
          <FilterInput value={filter} onChange={setFilter} placeholder="Filter sessions..." />
        </div>

        <SessionList bootstrap={bootstrap} filter={filter} />
      </div>
    </PageShell>
  );
}
