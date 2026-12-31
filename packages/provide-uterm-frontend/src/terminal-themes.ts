//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Theme palette and pure helpers for ProvideTerminal: theme name validation,
 * per-theme effect defaults, and DOM-class application. Kept free of the
 * widget class so the same helpers can be unit-tested without instantiation.
 */

export type ThemeName = "crt" | "bbs" | "glass" | "code";

export interface ThemeEffectFlags {
  scanlines: boolean;
  vignette: boolean;
  glow: boolean;
}

export const THEME_DEFAULTS: Record<ThemeName, ThemeEffectFlags> = {
  crt: { scanlines: true, vignette: true, glow: false },
  bbs: { scanlines: false, vignette: false, glow: false },
  glass: { scanlines: false, vignette: false, glow: true },
  code: { scanlines: false, vignette: false, glow: false },
};

export function asThemeName(value: string | null | undefined): ThemeName {
  return value === "bbs" || value === "glass" || value === "crt" ? value : "code";
}

/**
 * Apply theme + effect classes to a root element, replacing any previous theme.
 * The widget calls this on initial render and after every settings change.
 */
export function applyThemeClasses(root: HTMLElement, theme: ThemeName, effects: ThemeEffectFlags): void {
  root.classList.remove(
    "theme-crt",
    "theme-bbs",
    "theme-glass",
    "theme-code",
    "fx-scanlines",
    "fx-vignette",
    "fx-glow",
  );
  root.classList.add(`theme-${theme}`);
  if (effects.scanlines) root.classList.add("fx-scanlines");
  if (effects.vignette) root.classList.add("fx-vignette");
  if (effects.glow) root.classList.add("fx-glow");
}

/** Page + terminal background colors applied as CSS custom properties. */
export function applyColors(root: HTMLElement, pageBg: string, termBg: string): void {
  root.style.setProperty("--bg-page", pageBg);
  root.style.setProperty("--bg-terminal", termBg);
  root.style.background = pageBg;
}

import { html, type TemplateResult } from "lit";

/** HTML fragment for the theme-picker row in the settings panel. */
export function buildThemeButtonsHtml(): TemplateResult {
  return html`
        <div class="theme-options" role="group" aria-label="Theme">
          <button type="button" class="theme-btn" data-theme="code" aria-label="Code theme">Code</button>
          <button type="button" class="theme-btn" data-theme="crt" aria-label="CRT theme">CRT</button>
          <button type="button" class="theme-btn" data-theme="bbs" aria-label="BBS/DOS theme">BBS/DOS</button>
          <button type="button" class="theme-btn" data-theme="glass" aria-label="Glass theme">Glass</button>
        </div>`;
}

// Only remap the 16 named ANSI slots. Explicit RGB sequences belong to the application.
export const terminalPalette = {
  black: "#091219", red: "#ff9791", green: "#86efc1", yellow: "#ffca78",
  blue: "#8acaff", magenta: "#d5adff", cyan: "#73dce8", white: "#d5e5eb",
  brightBlack: "#829ca8", brightRed: "#ffb7b1", brightGreen: "#acfada", brightYellow: "#ffe1a2",
  brightBlue: "#afdbff", brightMagenta: "#e5caff", brightCyan: "#a2f1f7", brightWhite: "#ffffff",
};

export const lightTerminalPalette = {
  black: "#091219", red: "#a43136", green: "#106544", yellow: "#814b00",
  blue: "#155692", magenta: "#713c9a", cyan: "#00616b", white: "#e6edf3",
  brightBlack: "#526670", brightRed: "#c13135", brightGreen: "#007249", brightYellow: "#935400",
  brightBlue: "#0066b4", brightMagenta: "#8c43b6", brightCyan: "#00737b", brightWhite: "#ffffff",
};

// xterm draws onto a canvas and can't resolve the interface's CSS light-dark() values.
export function interfaceBackground(): string {
  const theme = document.documentElement.dataset.utTheme;
  if (theme === "contrast") return "#000000";
  const light = theme === "light" || (theme === "system" && window.matchMedia?.("(prefers-color-scheme: light)").matches);
  return light ? "#f3f7f8" : "#091219";
}

export function terminalColors(background = interfaceBackground()) {
  const rgb = Number.parseInt(background.slice(1), 16);
  const channel = (shift: number) => {
    const value = ((rgb >> shift) & 255) / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  };
  const light = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0) > 0.18;
  return {
    ...(light ? lightTerminalPalette : terminalPalette),
    background,
    foreground: background === "#f3f7f8" ? "#132731" : background === "#091219" ? "#eef6f4" : light ? "#000000" : "#ffffff",
    cursor: light ? "#006647" : "#86efc1",
    cursorAccent: background,
    selectionBackground: light ? "#07543f44" : "#86efc144",
  };
}

export function observeInterfaceTheme(refresh: () => void): () => void {
  const observer = new MutationObserver(refresh);
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-ut-theme"] });
  const scheme = window.matchMedia?.("(prefers-color-scheme: light)");
  scheme?.addEventListener?.("change", refresh);
  return () => {
    observer.disconnect();
    scheme?.removeEventListener?.("change", refresh);
  };
}
