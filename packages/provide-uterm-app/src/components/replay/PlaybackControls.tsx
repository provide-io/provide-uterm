//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useReplayStore } from "../../stores/replayStore";
import styles from "./ReplayPage.module.css";

interface PlaybackControlsProps {
  sessionId: string;
}

export function PlaybackControls({ sessionId }: PlaybackControlsProps) {
  const { entries, index, filter, limit, playing, speed, load, setFilter, setLimit, first, prev, next, last, setPlaying, setSpeed } = useReplayStore();

  return (
    <div className={styles.controlBar}>
      <div className={styles.navButtons}>
        <NavButton onClick={first} label="First event" path="M5 5v14M17 5l-7 7 7 7" disabled={index === 0} />
        <NavButton onClick={prev} label="Previous event" path="M15 5l-7 7 7 7" disabled={index === 0} />
        <button
          type="button"
          aria-label={playing ? "Pause" : "Play"}
          data-command={playing ? "Pause recording playback" : "Play recording"}
          disabled={entries.length < 2}
          onClick={() => {
            if (!playing && index === entries.length - 1) first();
            setPlaying(!playing);
          }}
          className="play-btn btn-primary"
        >
          {playing ? "\u23F8" : "\u25B6"}
        </button>
        <NavButton onClick={next} label="Next event" path="M9 5l7 7-7 7" disabled={index >= entries.length - 1} />
        <NavButton onClick={last} label="Last event" path="M19 5v14M7 5l7 7-7 7" disabled={index >= entries.length - 1} />
      </div>

      <select aria-label="Playback speed" value={String(speed)}
        onChange={(e) => setSpeed(Number(e.target.value) as 0.5 | 1 | 2 | 4)}
        className="select-sm">
        <option value="0.5">0.5x</option>
        <option value="1">1x</option>
        <option value="2">2x</option>
        <option value="4">4x</option>
      </select>

      <select aria-label="Event type" value={filter}
        onChange={(e) => { setFilter(e.target.value); void load(sessionId); }}
        className="select-sm">
        <option value="">All events</option>
        <option value="read">read</option>
        <option value="send">send</option>
        <option value="runtime_started">runtime_started</option>
        <option value="runtime_error">runtime_error</option>
      </select>

      <select aria-label="Event limit" value={String(limit)}
        onChange={(e) => { setLimit(Number(e.target.value)); void load(sessionId); }}
        className="select-sm">
        <option value="25">25</option>
        <option value="100">100</option>
        <option value="200">200</option>
      </select>

      <div className="flex-spacer" />
      <span className={styles.eventCount}>
        Event {entries.length > 0 ? index + 1 : 0} of {entries.length}
      </span>
    </div>
  );
}

function NavButton({ onClick, label, path, disabled }: {
  onClick: () => void;
  label: string;
  path: string;
  disabled: boolean;
}) {
  return (
    <button type="button" onClick={onClick} className="nav-btn" title={label} aria-label={label} disabled={disabled}>
      <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24">
        <path d={path} stroke="currentColor" fill="none" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    </button>
  );
}
