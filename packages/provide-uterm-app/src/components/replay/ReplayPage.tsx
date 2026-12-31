//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { getQueryParam, replaceQueryParams } from "../../utils/urlState";
import { useEffect, useRef } from "react";
import type { AppBootstrap } from "../../api/types";
import { rememberPosition } from "../../stores/replayPosition";
import { useReplayStore } from "../../stores/replayStore";
import { AppHeader } from "../layout/AppHeader";
import { PageTitle } from "../layout/PageTitle";
import { PageShell } from "../layout/PageShell";
import { EventDetail } from "./EventDetail";
import { PlaybackControls } from "./PlaybackControls";
import { ScreenPreview } from "./ScreenPreview";
import { TimelineCanvas } from "./TimelineCanvas";
import styles from "./ReplayPage.module.css";

export interface ReplayPageProps {
  bootstrap: AppBootstrap;
}

export function ReplayPage({ bootstrap }: ReplayPageProps) {
  const sessionId = bootstrap.session_id;
  if (!sessionId) throw new Error("replay bootstrap missing session_id");

  const { entries, index, origin, loading, error, load, filter, limit, playing, setFilter } = useReplayStore();
  const entry = entries[index] ?? null;
  const requested = useRef(getQueryParam("event"));

  useEffect(() => {
    // Only write a shareable index while paused, and in the default window.
    // During playback the browser can rate-limit history writes.
    if (filter || limit !== 200) {
      requested.current = null;
      replaceQueryParams({ event: null });
      return;
    }
    if (loading || playing || !entries.length) return;
    const raw = requested.current;
    requested.current = null;
    if (raw && /^[1-9]\d*$/.test(raw) && Number.isSafeInteger(Number(raw))) {
      const target = Math.min(entries.length, Number(raw)) - 1;
      if (target !== index) {
        useReplayStore.getState().setIndex(target);
        return;
      }
    }
    replaceQueryParams({ event: String(index + 1) });
  }, [index, entries.length, loading, filter, limit, playing]);

  useEffect(() => {
    void load(sessionId);
    const save = () => {
      const state = useReplayStore.getState();
      rememberPosition(sessionId, state.origin, state.entries[state.index]?.ts ?? null);
    };
    window.addEventListener("pagehide", save);
    return () => {
      window.removeEventListener("pagehide", save);
      save();
      useReplayStore.getState().setPlaying(false);
    };
  }, [sessionId, load]);

  return (
    <PageShell>
      <AppHeader
        bootstrap={bootstrap}
        crumbs={[
          { label: bootstrap.title, href: `${bootstrap.app_path}/operator/${encodeURIComponent(sessionId)}` },
          { label: "Replay" },
        ]}
        right={
          <span style={{ fontSize: 12, color: "var(--text-tertiary)" }}>
            {entries.length} {entries.length === 1 ? "event" : "events"}
          </span>
        }
      />

      {entries.length === 0 ? (
        <main id="ut-main" tabIndex={-1} className={styles.empty}>
          {loading ? <h1>Loading recording…</h1> : (
            <>
              <h1>{error ? "Recording unavailable" : filter ? "No matching events" : "No recorded events yet"}</h1>
              {error ? <p role="alert">{error}</p> : (
                <p>{filter ? "Clear the event filter to review the rest of this recording." :
                  "Events appear here when recording is enabled and the session has activity."}</p>
              )}
              <div className={styles.choices}>
                <button type="button" className="btn-primary" onClick={() => {
                  if (filter && !error) setFilter("");
                  void load(sessionId);
                }}>
                  {error ? "Retry" : filter ? "Show all events" : "Check again"}
                </button>
                <a className="action-link" href={`${bootstrap.app_path}/session/${encodeURIComponent(sessionId)}`}>Open session</a>
                <a href={`${bootstrap.app_path}/`}>All sessions</a>
              </div>
            </>
          )}
        </main>
      ) : (
        <main id="ut-main" tabIndex={-1} className={styles.player}>
          <PageTitle>Recording · {bootstrap.title}</PageTitle>
          <div className={styles.controls}>
            <PlaybackControls sessionId={sessionId} />
            <TimelineCanvas />
            <div className={styles.legend}>
              <LegendItem color="var(--success)" label="read" />
              <LegendItem color="var(--info)" label="send" />
              <LegendItem color="var(--danger)" label="error" />
              <LegendItem color="var(--warning)" label="runtime" />
            </div>
          </div>

          <div className={styles.splitPane}>
            <section aria-label="Screen snapshot" className={styles.screenPane}>
              <ScreenPreview entry={entry} origin={origin} index={index} />
            </section>
            <section aria-label="Event details" className={styles.detailPane}>
              <EventDetail entry={entry} origin={origin} />
            </section>
          </div>
        </main>
      )}
    </PageShell>
  );
}

function LegendItem({ color, label }: { color: string; label: string }) {
  return (
    <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
      <div style={{ width: 8, height: 8, borderRadius: 2, background: color }} />
      {label}
    </div>
  );
}
