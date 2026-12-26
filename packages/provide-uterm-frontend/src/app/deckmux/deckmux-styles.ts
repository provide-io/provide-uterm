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
    max-width: 320px;
  }

  .dm-toast {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    background: #161b22;
    border: 1px solid #30363d;
    border-radius: 8px;
    box-shadow: 0 4px 16px rgba(1, 4, 9, 0.5);
    font-size: 13px;
    color: #e6edf3;
    pointer-events: all;
    animation: dm-toast-in 0.2s ease;
    flex-wrap: wrap;
  }

  .dm-toast--request {
    border-color: #388bfd;
  }

  .dm-toast--warning {
    border-color: #d29922;
    flex-direction: column;
    align-items: flex-start;
  }

  .dm-toast--transfer {
    border-color: #3fb950;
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
  }

  .dm-toast-actions {
    display: flex;
    gap: 6px;
    margin-left: auto;
    flex-shrink: 0;
  }

  .dm-toast-btn {
    font-size: 12px;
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

  .dm-toast-btn--accept {
    background: #238636;
    color: #fff;
    border-color: #2ea043;
  }

  .dm-toast-btn--accept:hover {
    background: #2ea043;
  }

  .dm-toast-btn--deny {
    background: #21262d;
    color: #c9d1d9;
    border-color: #30363d;
  }

  .dm-toast-btn--deny:hover {
    background: #30363d;
    color: #e6edf3;
  }

  .dm-countdown-bar {
    width: 100%;
    height: 3px;
    background: #30363d;
    border-radius: 2px;
    overflow: hidden;
    margin-top: 6px;
  }

  .dm-countdown-fill {
    height: 100%;
    background: #d29922;
    border-radius: 2px;
    transition: width 0.1s linear;
  }

  .dm-keystroke-queue {
    position: absolute;
    z-index: 50;
    background: rgba(22, 27, 34, 0.92);
    border: 1px solid #30363d;
    border-radius: 4px;
    padding: 3px 8px;
    font-size: 12px;
    font-family: "Fira Code", "DejaVu Sans Mono", "Consolas", monospace;
    color: #e6edf3;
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
