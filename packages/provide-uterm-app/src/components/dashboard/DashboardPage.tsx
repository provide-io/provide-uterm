//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useState } from "react";
import { quickConnect } from "../../api/sessions";
import type { AppBootstrap } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { FilterInput } from "../common/FilterInput";
import { MetricCard } from "../common/MetricCard";
import { AppHeader } from "../layout/AppHeader";
import { PageShell } from "../layout/PageShell";
import { WorkspacePicker } from "./WorkspacePicker";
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

  const [opening, setOpening] = useState(false);
  const [openError, setOpenError] = useState("");

  async function openDemo() {
    setOpening(true);
    setOpenError("");
    try {
      const result = await quickConnect({ connector_type: "shell", display_name: "uTerm Shell" });
      window.location.assign(result.url);
    } catch (err) {
      setOpening(false);
      setOpenError(err instanceof Error ? err.message : "Could not open the demo shell.");
    }
  }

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
      <main id="ut-main" tabIndex={-1} className={styles.content}>
        <div className={styles.headerRow}>
          <h1 className={styles.title}>Session overview</h1>
          <button type="button" onClick={() => void refresh()} disabled={loading}>
            {loading ? "Loading…" : "Refresh"}
          </button>
        </div>

        {error && <div role="alert" className={styles.error}>{error}</div>}
        {openError && <div role="alert" className={styles.error}>{openError}</div>}
        {!loading && !error && sessions.length === 0 && (
          <section className={styles.welcome}>
            <h2>Open your first session</h2>
            <p>Try built-in commands in a private demo shell, or connect to a remote machine.</p>
            <div className={styles.choices}>
              <button type="button" className="btn-primary" disabled={opening} onClick={() => void openDemo()}>
                {opening ? "Opening…" : "Try uTerm Shell"}
              </button>
              <a className="action-link" href={`${bootstrap.app_path}/connect?transport=ssh`}>Connect with SSH</a>
            </div>
          </section>
        )}

        {sessions.length > 0 && (
          <>
            <div className={styles.metricGrid}>
              <MetricCard label="Sessions" value={sessions.length} />
              <MetricCard label="Live" value={live.length} color="var(--success)" />
              <MetricCard label="Errors" value={errors.length} color={errors.length ? "var(--danger)" : undefined} />
              <MetricCard label="Recording" value={recording.length} />
            </div>

            {!error && <WorkspacePicker bootstrap={bootstrap} sessions={live} />}
            <div className={styles.listHeader}>
              <h2>Sessions</h2>
              <div className="flex-spacer" />
              <FilterInput value={filter} onChange={setFilter} placeholder="Filter sessions..." />
            </div>

            <SessionList bootstrap={bootstrap} filter={filter} />
          </>
        )}
      </main>
    </PageShell>
  );
}
