//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useEffect, useId, useRef, useState } from "react";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { panelsLink } from "./panelsLink";
import styles from "./SessionMenu.module.css";

interface SessionMenuProps {
  bootstrap: AppBootstrap;
  sessionId: string;
  summary: SessionSummary | null;
}

export function SessionMenu({ bootstrap, sessionId, summary }: SessionMenuProps) {
  const [open, setOpen] = useState(false);
  const [showIds, setShowIds] = useState(false);
  const [copy, setCopy] = useState<"idle" | "done" | "manual">("idle");
  const menu = useRef<HTMLSpanElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const id = useId();
  const { sessions, refresh, loading, error } = useDashboardStore();
  const other = sessions.filter((s) => s.connected && s.sessionId !== sessionId);
  const app = bootstrap.app_path;
  const panels = panelsLink(bootstrap, sessionId);
  const target = encodeURIComponent(sessionId);
  const view = `${app}/session/${target}`;
  const share = `${window.location.origin}${view}`;
  const name = summary?.displayName || sessionId;
  const hasIds = name !== sessionId || other.some((s) => s.displayName && s.displayName !== s.sessionId);

  useEffect(() => {
    if (!open) {
      setShowIds(false);
      return;
    }
    void refresh();
    function dismiss(event: Event) {
      if (!event.composedPath().includes(menu.current as HTMLElement)) setOpen(false);
    }
    function onEscape(event: KeyboardEvent) {
      if (event.key !== "Escape") return;
      setOpen(false);
      button.current?.focus();
    }
    document.addEventListener("pointerdown", dismiss);
    document.addEventListener("focusin", dismiss);
    document.addEventListener("keydown", onEscape);
    return () => {
      document.removeEventListener("pointerdown", dismiss);
      document.removeEventListener("focusin", dismiss);
      document.removeEventListener("keydown", onEscape);
    };
  }, [open, refresh]);

  async function copyLink() {
    setOpen(true);
    try {
      await navigator.clipboard.writeText(share);
      setCopy("done");
    } catch {
      setCopy("manual");
    }
  }

  return (
    <span className={styles.menu} ref={menu}>
      <button type="button" ref={button} aria-expanded={open} aria-controls={id}
        data-command="Session options" aria-label={`Session options for ${name}`}
        onClick={() => { setOpen(!open); setCopy("idle"); }}>
        <span>{name}</span><span aria-hidden="true">⌄</span>
      </button>
      <button type="button" className={styles.copy} data-command="Copy session link" data-ux-action="copy-session"
        aria-label="Copy session link" title="Copy session link for someone who already has access"
        onClick={() => void copyLink()}>
        <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none"
          stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <path d="M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7"/>
        </svg>
      </button>
      <span id={id} hidden={!open} className={styles.list}>
        <strong>{name}</strong>
        {hasIds && (
          <button type="button" className={styles.details} data-testid="session-details"
            aria-expanded={showIds} onClick={() => setShowIds(!showIds)}>
            <span aria-hidden="true">{showIds ? "−" : "+"}</span> Session IDs
          </button>
        )}
        {showIds && name !== sessionId && <code className={styles.identifier}>{sessionId}</code>}
        {bootstrap.page_kind === "operator"
          ? <a href={view}>Return to terminal</a>
          : <a href={`${app}/operator/${target}`}>Manage session</a>}
        {panels && <a href={panels}>Open in Panels</a>}
        {summary?.recordingAvailable && <a href={`${app}/replay/${target}`}>Review recording</a>}
        {copy !== "idle" && <span className={styles.note} role="status">
          {copy === "manual" ? "Copy the link below." : "Copied."}
          {" "}Only people with access can open it.
        </span>}
        {copy === "manual" && <input aria-label="Session link" readOnly value={share} onFocus={(e) => e.target.select()} />}
        <strong>Switch sessions</strong>
        {loading ? <span className={styles.note}>Finding live sessions…</span> :
          error ? <button type="button" onClick={() => void refresh()}>Couldn’t load sessions · Retry</button> :
          other.length ? other.map((s) => (
            <a key={s.sessionId} href={`${app}/session/${encodeURIComponent(s.sessionId)}`}>
              {s.displayName || s.sessionId} <span className={styles.note}>{s.connectorType}</span>
              {showIds && s.displayName && s.displayName !== s.sessionId && (
                <code className={styles.identifier}>{s.sessionId}</code>
              )}
            </a>
          )) : <span className={styles.note}>No other live sessions</span>}
        <a href={`${app}/connect`}>New connection</a>
        <a href={`${app}/`}>All sessions</a>
      </span>
    </span>
  );
}
