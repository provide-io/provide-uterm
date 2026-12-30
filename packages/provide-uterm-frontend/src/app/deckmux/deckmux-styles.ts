//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { css } from "lit";

/** What DeckMux draws outside its own elements: the toasts, the keys that wait, and the bar's place. */
const deckMuxStyles = css`
  @keyframes dm-toast-in {
    from {
      opacity: 0;
      transform: translateY(-6px);
    }
    to {
      opacity: 1;
      transform: translateY(0);
    }
  }

  .dm-bar-host {
    width: 100%;
    flex-shrink: 0;
  }

  .dm-toast-container {
    position: absolute;
    top: 8px;
    right: 16px;
    z-index: 100;
    display: flex;
    flex-direction: column;
    gap: 8px;
    pointer-events: none;
    max-width: min(320px, calc(100% - 24px));
    font-family: var(--ut-ui, system-ui, sans-serif);
  }

  .dm-toast {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    background: var(--ut-panel, #101e27);
    border: 1px solid var(--ut-line, #304653);
    border-radius: 8px;
    box-shadow: 0 4px 16px rgba(1, 4, 9, 0.5);
    font-size: 13px;
    color: var(--ut-text, #eef6f4);
    pointer-events: all;
    animation: dm-toast-in 0.2s ease;
    flex-wrap: wrap;
  }

  .dm-toast--request {
    border-color: var(--ut-info, #8acaff);
  }

  .dm-toast--warning {
    border-color: var(--ut-warn, #ffca78);
    flex-direction: column;
    align-items: flex-start;
  }

  .dm-toast--transfer {
    border-color: var(--ut-accent, #86efc1);
  }

  .dm-toast-dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    flex-shrink: 0;
  }

  .dm-toast-message {
    flex: 1;
    min-width: 0;
    line-height: 1.4;
    overflow-wrap: anywhere;
  }

  .dm-toast-actions {
    display: flex;
    gap: 6px;
    margin-left: auto;
    flex-shrink: 0;
  }

  .dm-toast-btn {
    font-size: 12px;
    min-height: 36px;
    font-family: inherit;
    padding: 4px 10px;
    border-radius: 5px;
    border: 1px solid transparent;
    cursor: pointer;
    font-weight: 500;
    line-height: 1.4;
    transition:
      background 0.15s ease,
      border-color 0.15s ease;
  }

  @media (prefers-reduced-motion: reduce) {
    .dm-toast { animation: none; }
    .dm-toast .dm-countdown-fill { transition: none; }
  }

  .dm-toast-btn:focus-visible {
    outline: 2px solid var(--ut-info, #8acaff);
    outline-offset: 2px;
  }

  .dm-toast-btn--accept {
    background: var(--ut-accent, #86efc1);
    color: var(--ut-on-accent, #082219);
    border-color: var(--ut-accent, #86efc1);
  }

  .dm-toast-btn--accept:hover {
    background: var(--ut-accent, #86efc1);
    filter: brightness(1.08);
  }

  .dm-toast-btn--deny {
    background: var(--ut-raised, #182b36);
    color: var(--ut-text, #eef6f4);
    border-color: var(--ut-line, #304653);
  }

  .dm-toast-btn--deny:hover {
    background: var(--ut-line, #304653);
    color: var(--ut-text, #eef6f4);
  }

  .dm-countdown-bar {
    width: 100%;
    height: 3px;
    background: var(--ut-line, #304653);
    border-radius: 2px;
    overflow: hidden;
    margin-top: 6px;
  }

  .dm-countdown-fill {
    height: 100%;
    background: var(--ut-warn, #ffca78);
    border-radius: 2px;
    transition: width 0.1s linear;
  }

  .dm-keystroke-queue {
    position: absolute;
    z-index: 50;
    background: var(--ut-panel, #101e27);
    border: 1px solid var(--ut-line, #304653);
    border-radius: 4px;
    padding: 3px 8px;
    font-size: 12px;
    font-family: var(--ut-mono, monospace);
    color: var(--ut-text, #eef6f4);
    pointer-events: none;
    white-space: nowrap;
    box-shadow: 0 2px 8px rgba(1, 4, 9, 0.4);
  }
`;

/**
 * Give the tree that `element` is in the styles of DeckMux, once. A page's own
 * stylesheet would not do: it ends at the shadow root the terminal can be in.
 */
export function bringDeckMuxStyles(element: Element): void {
  const root = element.getRootNode();
  const sheet = deckMuxStyles.styleSheet;
  if (!sheet || !(root instanceof Document || root instanceof ShadowRoot)) return;
  if (!root.adoptedStyleSheets.includes(sheet)) root.adoptedStyleSheets.push(sheet);
}
