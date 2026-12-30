//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useId, useRef, useState } from "react";
import { clearLayoutRequest, compatibleLayouts, queueLayout } from "../../../../provide-uterm-frontend/src/workspace-handoff";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { useConfirmationFocus } from "../common/useConfirmationFocus";
import { panelsLink } from "../session/panelsLink";
import { liveTerminal, type Workspace } from "./workspaceMemory";
import styles from "./WorkspacePicker.module.css";

interface SavedWorkspaceProps {
  bootstrap: AppBootstrap;
  workspace: Workspace;
  sessions: SessionSummary[];
  forget: () => void;
}

function sourceSummary(id: string, sessions: SessionSummary[]) {
  const current = sessions.find((session) => session.sessionId === id);
  if (!current) return "Unavailable · removed, renamed or no longer accessible";
  if (!liveTerminal(current)) return `${current.displayName} · not a live terminal`;
  return current.displayName;
}

export function SavedWorkspace({ bootstrap, workspace, sessions, forget }: SavedWorkspaceProps) {
  const { name, ids, layout } = workspace;
  const [asked, setAsked] = useState(false);
  const [error, setError] = useState("");
  const { trigger, cancel } = useConfirmationFocus(asked);
  const description = useId();
  const mounted = useRef(false);
  const { refresh, loading, error: dashboardError } = useDashboardStore();
  const ready = ids.every((id) => sessions.some((s) => s.sessionId === id && liveTerminal(s)));
  const unavailable = layout && !compatibleLayouts(ids).includes(layout);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  async function restore() {
    setError("");
    // Never open a partial workspace or substitute a similarly named session.
    await refresh();
    if (!mounted.current) return;
    const latest = useDashboardStore.getState();
    if (latest.error || latest.loading) return;
    if (!ids.every((id) => latest.sessions.some((s) => s.sessionId === id && liveTerminal(s)))) {
      setError("A terminal is no longer available. Review the current sources before opening.");
      return;
    }
    const href = panelsLink(bootstrap, ids);
    if (!href) return;
    try {
      if (layout && !unavailable) queueLayout(ids, layout, href);
      else clearLayoutRequest();
      window.location.assign(href);
    } catch {
      setError("Couldn’t prepare the layout. Check browser storage and refresh the dashboard.");
    }
  }

  return (
    <li className={styles.savedRow}>
      <div className={styles.details}>
        <strong>{name}</strong>
        <div id={description}>
          {layout && <p>{unavailable ? `Layout “${layout}” is missing or incompatible.` : `Layout · ${layout}`}</p>}
          {dashboardError || loading ? (
            <p>{dashboardError ? "Refresh the session list to check access." : "Checking sessions…"}</p>
          ) : (
            <>
              <ol className={styles.order}>
                {ids.map((id, index) => <li key={id}>T{index + 1} · {sourceSummary(id, sessions)}</li>)}
              </ol>
              {!ready && <p>Refresh when all terminals are live, or build a workspace with different sessions.</p>}
            </>
          )}
          {asked && <p>Forget this shortcut? The sessions and saved layouts stay available.</p>}
        </div>
        {error && <p role="alert">{error}</p>}
      </div>
      <div className={styles.controls}>
        {asked ? (
          <>
            <button type="button" ref={cancel} aria-describedby={description}
              onKeyDown={(e) => { if (e.key === "Escape") setAsked(false); }}
              onClick={() => setAsked(false)}>Cancel</button>
            <button type="button" className="btn-danger-outline" aria-label={`Confirm removal of ${name}`}
              onKeyDown={(e) => { if (e.key === "Escape") setAsked(false); }}
              onClick={forget}>Confirm removal</button>
          </>
        ) : (
          <>
            <button type="button" aria-describedby={description} data-command={unavailable ? undefined : `Restore workspace ${name}`}
              aria-label={`${unavailable ? "Open without layout" : "Restore"} ${name}`}
              disabled={!ready || loading || !!dashboardError} onClick={() => void restore()}>
              {unavailable ? "Open without layout" : "Restore"}
            </button>
            <button type="button" ref={trigger} aria-label={`Forget ${name}`} onClick={() => setAsked(true)}>Forget</button>
          </>
        )}
      </div>
    </li>
  );
}
