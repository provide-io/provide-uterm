//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { useCallback, useEffect, useRef } from "react";
import { useReplayStore } from "../../stores/replayStore";
import styles from "./ReplayPage.module.css";
import { formatElapsed } from "./replayTime";

const BAR_WIDTH = 2;
const BAR_GAP = 1;
const CANVAS_HEIGHT = 48;

export function TimelineCanvas() {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const { entries, index, origin, setIndex } = useReplayStore();

  const draw = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    canvas.width = rect.width * dpr;
    canvas.height = CANVAS_HEIGHT * dpr;
    ctx.scale(dpr, dpr);
    canvas.style.height = `${CANVAS_HEIGHT}px`;

    const theme = getComputedStyle(canvas);
    const success = theme.getPropertyValue("--ut-accent").trim() || "#92ffbf";
    const warning = theme.getPropertyValue("--ut-warn").trim() || "#ffca78";
    const colors: Record<string, string> = {
      read: success,
      send: theme.getPropertyValue("--ut-info").trim() || "#8acaff",
      runtime_error: theme.getPropertyValue("--ut-error").trim() || "#ff9791",
      runtime_started: warning,
      log_start: warning,
      log_stop: warning,
    };
    ctx.fillStyle = theme.getPropertyValue("--ut-panel").trim() || "#0c1c17";
    ctx.fillRect(0, 0, rect.width, CANVAS_HEIGHT);

    if (entries.length === 0) return;

    const maxBars = Math.max(1, Math.floor((rect.width - 8) / (BAR_WIDTH + BAR_GAP)));
    const step = entries.length > maxBars ? entries.length / maxBars : 1;
    const barCount = Math.min(entries.length, maxBars);
    // Match click position and playhead even on short recordings.
    const totalBarWidth = (rect.width - 8 - BAR_WIDTH) / Math.max(1, barCount - 1);
    const startX = 4;

    // Draw bars
    for (let i = 0; i < barCount; i++) {
      const entryIdx = Math.min(Math.floor(i * step), entries.length - 1);
      const entry = entries[entryIdx];
      if (!entry) continue;
      const color = colors[entry.event] ?? success;
      // Height based on data size or fixed
      const dataSize = entry.payload ? JSON.stringify(entry.payload).length : 0;
      const h = Math.max(6, Math.min(28, 6 + Math.log2(dataSize + 1) * 4));
      const x = startX + i * totalBarWidth;
      const y = CANVAS_HEIGHT - 17 - h;

      ctx.globalAlpha = 0.6;
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.roundRect(x, y, BAR_WIDTH, h, 1);
      ctx.fill();
    }

    // Draw seek indicator
    const seekX = startX + (index / Math.max(1, entries.length - 1)) * (barCount - 1) * totalBarWidth;
    ctx.globalAlpha = 0.8;
    ctx.fillStyle = theme.getPropertyValue("--ut-text").trim() || "#eef5f0";
    ctx.fillRect(seekX, 0, 2, CANVAS_HEIGHT - 15);
    ctx.globalAlpha = 1;

    // Time labels
    ctx.fillStyle = theme.getPropertyValue("--ut-muted").trim() || "#b7ccc0";
    ctx.font = "11px monospace";
    ctx.fillText(formatElapsed(entries[0]?.ts ?? null, origin), 4, CANVAS_HEIGHT - 4);
    if (entries.length > 1) {
      ctx.textAlign = "right";
      ctx.fillText(formatElapsed(entries[entries.length - 1]?.ts ?? null, origin), rect.width - 4, CANVAS_HEIGHT - 4);
      ctx.textAlign = "left";
    }
  }, [entries, index, origin]);

  useEffect(() => {
    draw();
    const handleResize = () => draw();
    window.addEventListener("resize", handleResize);
    return () => window.removeEventListener("resize", handleResize);
  }, [draw]);

  const current = entries[index];
  const elapsed = formatElapsed(current?.ts ?? null, origin);
  return (
    <div className={styles.timeline}>
      <canvas ref={canvasRef} role="img" aria-label={`Recording activity across ${entries.length} events`} data-testid="replay-density" />
      <input
        type="range"
        min={1}
        max={Math.max(1, entries.length)}
        value={index + 1}
        disabled={entries.length < 2}
        aria-label="Seek recording"
        aria-valuetext={current ? `Event ${index + 1} of ${entries.length}, ${current.event}, ${elapsed}` : "No events"}
        onChange={(event) => setIndex(event.currentTarget.valueAsNumber - 1)}
      />
    </div>
  );
}
