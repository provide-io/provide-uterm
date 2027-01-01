//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Settings persistence and panel-HTML builder for ProvideTerminal. The widget
 * class owns the panel's event wiring; this module owns the data model,
 * defaults, localStorage round-tripping, and DOM markup.
 */

import { asThemeName, buildThemeButtonsHtml, type ThemeName } from "./terminal-themes.js";

export interface TerminalConfig {
  onPresenceMessage?: (frame: Record<string, unknown>) => void;
  wsUrl?: string;
  theme?: ThemeName;
  cols?: number;
  rows?: number;
  fontSize?: number;
  pageBg?: string;
  termBg?: string;
  scanlines?: boolean;
  vignette?: boolean;
  glow?: boolean;
  storageKey?: string;
  title?: string | null;
}

export interface TerminalSettings {
  followInterface: boolean;
  theme: ThemeName;
  cols: number;
  rows: number;
  fontSize: number;
  pageBg: string;
  termBg: string;
  scanlines: boolean;
  vignette: boolean;
  glow: boolean;
  storageKey: string;
  title: string | null;
}

export const DEFAULTS: TerminalSettings = {
  followInterface: true,
  theme: "code",
  cols: 80,
  rows: 25,
  fontSize: 14,
  pageBg: "#071310",
  termBg: "#071310",
  scanlines: false,
  vignette: false,
  glow: false,
  storageKey: "provide-uterm-settings",
  title: null,
};

/**
 * Merge constructor config over DEFAULTS, then layer any persisted settings
 * from localStorage on top. localStorage parse errors silently fall back to
 * the config-only baseline so a corrupt entry can never wedge startup.
 */
export function loadSettings(config: TerminalConfig): TerminalSettings {
  const base: TerminalSettings = {
    ...DEFAULTS, ...config, theme: asThemeName(config.theme),
    followInterface: config.pageBg === undefined && config.termBg === undefined,
  };
  try {
    const raw = localStorage.getItem(base.storageKey);
    if (!raw) return base;
    const parsed = JSON.parse(raw) as Partial<TerminalSettings>;
    return {
      ...base,
      ...appearance({ ...base, ...parsed }),
      theme: asThemeName(parsed.theme ?? base.theme),
      followInterface: parsed.followInterface ?? (base.followInterface &&
        (parsed.termBg ?? DEFAULTS.termBg) === DEFAULTS.termBg &&
        (parsed.pageBg ?? DEFAULTS.pageBg) === DEFAULTS.pageBg),
    };
  } catch {
    return base;
  }
}

export function saveSettings(settings: TerminalSettings): void {
  try {
    localStorage.setItem(settings.storageKey, JSON.stringify(appearance(settings)));
  } catch {
    // Storage can be disabled. Keep applying preferences for this session.
  }
}

// A new session owns its own connection and title, even with legacy preferences.
function appearance(settings: TerminalSettings) {
  const { theme, cols, rows, fontSize, pageBg, termBg, scanlines, vignette, glow } = settings;
  return { theme, cols, rows, fontSize, pageBg, termBg, scanlines, vignette, glow, followInterface: settings.followInterface };
}

import { html, type TemplateResult } from "lit";

/** Gear icon SVG used inside the settings-panel toggle button. */
export const GEAR_SVG: TemplateResult =
  html`<svg viewBox="0 0 24 24"><path d="M19.14 12.94c.04-.3.06-.61.06-.94 0-.32-.02-.64-.07-.94l2.03-1.58a.49.49 0 00.12-.61l-1.92-3.32a.49.49 0 00-.59-.22l-2.39.96c-.5-.38-1.03-.7-1.62-.94l-.36-2.54a.48.48 0 00-.48-.41h-3.84c-.24 0-.43.17-.47.41l-.36 2.54c-.59.24-1.13.57-1.62.94l-2.39-.96a.49.49 0 00-.59.22L2.74 8.87c-.12.21-.08.47.12.61l2.03 1.58c-.05.3-.07.62-.07.94s.02.64.07.94l-2.03 1.58a.49.49 0 00-.12.61l1.92 3.32c.12.22.37.29.59.22l2.39-.96c.5.38 1.03.7 1.62.94l.36 2.54c.05.24.24.41.48.41h3.84c.24 0 .44-.17.47-.41l.36-2.54c.59-.24 1.13-.56 1.62-.94l2.39.96c.22.08.47 0 .59-.22l1.92-3.32c.12-.22.07-.47-.12-.61l-2.01-1.58zM12 15.6A3.6 3.6 0 1112 8.4a3.6 3.6 0 010 7.2z"/></svg>`;

/**
 * Build the gear-button + overlay + settings-panel HTML for a given widget
 * instance. The {uid} suffix on every element ID lets multiple widgets coexist
 * on the same page without selector collisions.
 */
export function buildSettingsPanelHtml(uid: number): TemplateResult {
  return html`
      <button type="button" class="gear-btn" id="gearBtn-${uid}" aria-controls="settingsPanel-${uid}" aria-expanded="false" title="Settings" aria-label="Open terminal settings">${GEAR_SVG}</button>
      <div class="settings-overlay" id="settingsOverlay-${uid}"></div>
      <div class="settings-panel" id="settingsPanel-${uid}" role="dialog" aria-modal="true" aria-label="Terminal settings" data-testid="terminal-settings">
        <div class="preferences-title">Terminal settings<button type="button" id="closeSettings-${uid}">Done</button></div>
        <h3>Fit to window</h3>
        <div class="setting-row">
          <label for="setCols-${uid}">Columns</label>
          <input type="range" id="setCols-${uid}" min="80" max="120" value="80">
          <span class="val" id="valCols-${uid}">80</span>
        </div>
        <div class="setting-row">
          <label for="setRows-${uid}">Rows</label>
          <input type="range" id="setRows-${uid}" min="25" max="40" value="25">
          <span class="val" id="valRows-${uid}">25</span>
        </div>
        <div class="setting-row">
          <label for="setFontSize-${uid}">Font size</label>
          <input type="range" id="setFontSize-${uid}" min="11" max="18" value="14">
          <span class="val" id="valFontSize-${uid}">14px</span>
        </div>
        <h3>Colors</h3>
        <div class="setting-row">
          <label for="followInterface-${uid}">Match app colors</label>
          <input type="checkbox" id="followInterface-${uid}" data-testid="match-app-colors">
        </div>
        <div class="setting-row">
          <label for="setPageBg-${uid}">Page background</label>
          <input type="color" id="setPageBg-${uid}" value="#071310">
        </div>
        <div class="setting-row">
          <label for="setTermBg-${uid}">Terminal background</label>
          <input type="color" id="setTermBg-${uid}" value="#071310">
        </div>
        <details class="advanced-appearance" id="appearance-${uid}">
        <summary id="advanced-${uid}" data-testid="advanced-appearance">Advanced appearance</summary>
        <h3>Terminal style</h3>${buildThemeButtonsHtml()}
        <h3>Effects</h3>
        <div class="setting-row">
          <label for="fxScanlines-${uid}">Scanlines</label>
          <input type="checkbox" id="fxScanlines-${uid}">
        </div>
        <div class="setting-row">
          <label for="fxVignette-${uid}">Vignette</label>
          <input type="checkbox" id="fxVignette-${uid}">
        </div>
        <div class="setting-row">
          <label for="fxGlow-${uid}">Glow</label>
          <input type="checkbox" id="fxGlow-${uid}">
        </div>
        </details>
      </div>`;
}
