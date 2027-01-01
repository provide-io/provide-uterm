//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { css } from "lit";

export const hijackStyles = css`

  .ut-demo { display: flex; gap: 6px; padding: 6px; margin: 0; background: var(--ut-panel, #0c1c17); }
  .ut-demo input, .ut-demo button {
    min-height: 36px; padding: 6px 10px; color: var(--ut-text, #eef5f0); background: var(--ut-bg, #071310);
    border: 1px solid var(--ut-line, #27483c); border-radius: 6px; font: 14px var(--ut-mono, monospace);
  }
  .ut-demo input { flex: 1; min-width: 0; }
  .ut-demo input::placeholder { color: var(--ut-muted, #b7ccc0); opacity: 1; }
  .ut-demo button { cursor: pointer; background: var(--ut-accent, #92ffbf); color: var(--ut-on-accent, #082219); }
  .ut-demo :focus-visible { outline: 2px solid var(--ut-info, #8acaff); outline-offset: 1px; }
  :host {
    --bg: var(--ut-bg, #071310);
    --panel: var(--ut-panel, #0c1c17);
    --raised: var(--ut-raised, #132a22);
    --line: var(--ut-line, #27483c);
    --text: var(--ut-text, #eef5f0);
    --muted: var(--ut-muted, #b7ccc0);
    --accent: var(--ut-accent, #92ffbf);
    --error: var(--ut-error, #ff9791);
    --mono: var(--ut-mono, ui-monospace, monospace);
    width: 100%;
    height: 100%;
    min-width: 0;
    position: relative;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    color: var(--text);
    font: 13px/1.4 var(--ut-ui, system-ui, sans-serif);
    overflow: hidden;
  }
  * { box-sizing: border-box; }
  .hijack-toolbar, .hijack-controls, .hijack-status {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .hijack-toolbar {
    gap: 6px 12px;
    padding: 7px 10px;
    background: var(--panel);
    border-bottom: 1px solid var(--line);
  }
  .hijack-title, .hijack-prompt {
    font: 12px/1.5 var(--mono);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .hijack-title { font-weight: 600; max-width: 24ch; }
  .hijack-prompt { display: none; }
  /* Changing the row count would move the history the user just chose.
     Overlay the current status in place and leave session controls available. */
  .session-context {
    flex: 1 1 auto;
    min-width: min(100%, 215px);
    position: relative;
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    align-items: center;
    min-height: 30px;
  }
  .session-context:has(.history) > span { visibility: hidden; }
  .history {
    display: flex; align-items: center; gap: 5px;
    position: absolute; inset: 0;
    color: var(--ut-info, #8acaff); background: var(--panel);
  }
  .history span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .history button { flex: none; padding-inline: 6px; min-width: 28px; }
  @media (pointer: coarse) { .session-context { min-height: 38px; } }
  .hijack-status { flex-wrap: nowrap; font-weight: 550; overflow-wrap: anywhere; }
  .hijack-status.live { color: var(--accent); }
  .hijack-status.warn { color: var(--ut-warn, #ffca78); }
  .hijack-status.bad { color: var(--error); }
  .hijack-status-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: currentColor;
    flex-shrink: 0;
  }
  @media (prefers-reduced-motion: no-preference) {
    .retry .hijack-status-dot { animation: pulse 1.2s ease-in-out infinite alternate; }
    @keyframes pulse { to { opacity: 0.35; } }
    .activity-flash { box-shadow: 0 0 6px currentColor; }
  }
  .hijack-controls { margin-left: auto; gap: 4px; }
  .hbtn, .mkey, .hijack-input-send {
    padding: 5px 9px;
    min-height: 30px;
    border-radius: 5px;
    border: 1px solid var(--line);
    background: var(--raised);
    color: var(--text);
    font: 600 12px/1.4 var(--ut-ui, system-ui, sans-serif);
    cursor: pointer;
    touch-action: manipulation;
  }
  .hbtn.primary:enabled, .hijack-input-send {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--ut-on-accent, #082219);
  }
  .hbtn.danger:enabled { color: var(--ut-warn, #ffca78); }
  .hbtn:disabled { color: var(--muted); background: transparent; cursor: not-allowed; }
  .hbtn[aria-expanded="true"], .mkey:active { color: var(--accent); border-color: var(--accent); }
  button:enabled:hover { border-color: var(--text); }
  button:focus-visible, input:focus-visible, summary:focus-visible {
    outline: 2px solid var(--ut-info, #8acaff);
    outline-offset: 1px;
  }
  .hijack-terminal { background: var(--ut-bg, #071310); flex: 1; min-height: 0; overflow: hidden; position: relative; }
  :host([data-session-header="app"]) .hijack-title { display: none; }
  :host([data-session-header="app"]) .hijack-terminal { margin: 8px 10px; }
  .hijack-terminal.is-controlling { outline: 2px solid var(--accent); outline-offset: -2px; }
  .hijack-lease-pill {
    font: 600 12px var(--mono);
    border-radius: 1em;
    padding: 2px 8px;
    color: var(--accent);
    border: 1px solid currentColor;
  }
  .hijack-input-row { flex-wrap: wrap; }
  .hijack-input-chips { display: flex; flex-wrap: wrap; gap: 4px; }
  .hijack-input-chips .hijack-chip { font: 12px var(--mono); }
  .hijack-input-row, .mobile-keys {
    display: none;
    align-items: center;
    gap: 5px;
    padding: 6px 10px;
    background: var(--panel);
    border-top: 1px solid var(--line);
    flex-shrink: 0;
  }
  .hijack-input-row.visible.expanded, .mobile-keys.visible { display: flex; }
  @media (pointer: coarse) { .hijack-input-row.visible { display: flex; } }
  .hijack-input-field {
    flex: 1 0 min(100%, 140px);
    min-width: 0;
    text-overflow: ellipsis;
    background: var(--bg);
    border: 1px solid var(--line);
    border-radius: 5px;
    color: var(--text);
    font: 13px/1.5 var(--mono);
    padding: 5px 8px;
  }
  .hijack-input-row > .hbtn { flex: 0 0 36px; }
  .send-help {
    width: min(320px, 90vw);
    padding: 16px;
    background: var(--raised);
    color: var(--text);
    border: 1px solid var(--line);
    border-radius: 10px;
    font: 14px/1.6 var(--ut-ui, system-ui, sans-serif);
  }
  .send-help::backdrop { background: #02081066; }
  .send-help code { display: block; margin: 10px 0; color: var(--accent); }
  .hijack-input-field::placeholder { color: var(--muted); }
  .mobile-keys { flex-wrap: wrap; gap: 4px; }
  .mkey { font-family: var(--mono); min-width: 34px; flex: auto; }
  .hijack-analysis {
    border-top: 1px solid var(--line);
    flex-shrink: 0;
    max-height: min(160px, 30%);
    overflow: auto;
    color: var(--muted);
    scrollbar-color: var(--line) transparent;
  }
  .hijack-analysis summary {
    padding: 6px 10px;
    font-weight: 550;
    cursor: pointer;
    background: var(--panel);
    outline-offset: -3px;
  }
  .hijack-analysis summary:hover { color: var(--text); }
  .hijack-analysis pre {
    margin: 0;
    padding: 8px 12px;
    font: 12px/1.5 var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  @media (max-width: 520px) {
    .hijack-controls { margin-left: 0; }
    .hbtn { padding-inline: 5px; flex: auto; }
    .mkey { padding-inline: 3px; min-width: 28px; }
  }
  @media (pointer: coarse) {
    .hbtn, .mkey, .hijack-input-send { min-height: 38px; }
    .hijack-input-field { font-size: 16px; }
  }
`;
