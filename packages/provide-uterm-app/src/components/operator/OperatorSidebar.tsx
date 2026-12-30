//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useId, useRef, useState } from "react";
import { restartSession } from "../../api/sessions";
import type { AppBootstrap } from "../../api/types";
import { useSessionStore } from "../../stores/sessionStore";
import { ModeToggle } from "./ModeToggle";
import { SessionMeta } from "./SessionMeta";

interface OperatorSidebarProps {
  sessionId: string;
  bootstrap: AppBootstrap;
}

export function OperatorSidebar({ sessionId, bootstrap }: OperatorSidebarProps) {
  const { summary, analysis, modePending, utilityPending, switchMode, clear, analyze } = useSessionStore();

  const [confirm, setConfirm] = useState<"restart" | "clear" | null>(null);
  const [restarting, setRestarting] = useState(false);
  const [restartError, setRestartError] = useState("");

  const warning = useId();
  const returnTo = useRef<HTMLButtonElement | null>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (confirm) cancel.current?.focus();
    else if (returnTo.current) {
      returnTo.current.focus();
      returnTo.current = null;
    }
  }, [confirm]);

  async function execute() {
    returnTo.current = null;
    setConfirm(null);
    if (confirm === "clear") {
      await clear(sessionId);
      return;
    }
    setRestartError("");
    setRestarting(true);
    try {
      await restartSession(sessionId);
      window.location.reload();
    } catch (error) {
      setRestartError(error instanceof Error ? error.message : "Restart failed. Try again.");
      setRestarting(false);
    }
  }

  return (
    <>
      <div>
        <div className="section-label">Who can type?</div>
        <ModeToggle
          mode={summary?.inputMode ?? "hijack"}
          disabled={modePending}
          onChange={(mode) => void switchMode(sessionId, mode)}
        />
      </div>

      <div>
        <div className="section-label">Actions</div>
        <div className="sidebar-actions">
          <button type="button" className="sidebar-btn"
            disabled={utilityPending} onClick={() => void analyze(sessionId)}>
            Analyze screen
          </button>
          {summary?.recordingAvailable && <a className="action-link sidebar-btn"
            href={`${bootstrap.app_path}/replay/${encodeURIComponent(sessionId)}`}>
            View replay
          </a>}
          <button type="button" className="sidebar-btn"
            disabled={utilityPending || restarting} onClick={(event) => { returnTo.current = event.currentTarget; setConfirm("clear"); }}>
            Clear session
          </button>
        </div>
      </div>

      {confirm && (
        <fieldset style={{ border: "none" }} aria-label="Confirm session action"
          onKeyDown={(event) => { if (event.key === "Escape") setConfirm(null); }}>
          <p id={warning}>{confirm === "clear" ? "Clear this session for everyone?" : "Restarting interrupts everyone in this session."}</p>
          <button ref={cancel} type="button" aria-describedby={warning} onClick={() => setConfirm(null)}>Cancel</button>
          <button type="button" className="btn-danger-outline" aria-describedby={warning} onClick={() => void execute()}>
            {confirm === "clear" ? "Confirm clear" : "Confirm restart"}
          </button>
        </fieldset>
      )}

      {analysis && (
        <div>
          <div className="section-label">Analysis</div>
          <div className="code-box code-box-sm">
            {analysis}
          </div>
        </div>
      )}

      {summary && <SessionMeta summary={summary} />}

      <div className="flex-spacer" />

      <div className="border-section border-section-sm">
        {restartError && <p role="alert" className="error-text">{restartError}</p>}
        <button type="button" className="btn-full btn-danger-outline" disabled={restarting || utilityPending || !!confirm}
          onClick={(event) => { returnTo.current = event.currentTarget; setConfirm("restart"); }}>
          {restarting ? "Restarting…" : "Restart session"}
        </button>
      </div>
    </>
  );
}
