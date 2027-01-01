//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { ContextAction, DeckMuxUser } from "./types.js";
import "./context-menu.js";
import type { ContextMenu } from "./context-menu.js";

const TOAST_AUTO_DISMISS_MS = 6_000;
const KEYSTROKE_AUTO_HIDE_MS = 2_000;

export class DeckMuxControlPanel {
  private readonly _container: HTMLElement;
  private _contextMenu: HTMLElement | null = null;
  private _menuTrigger: HTMLElement | null = null;
  private _toastContainer: HTMLElement | null = null;
  private _countdownTimer: ReturnType<typeof setInterval> | null = null;
  private _toastDismissTimer: ReturnType<typeof setTimeout> | null = null;
  private _keystrokeEls = new Map<string, { el: HTMLElement; timer: ReturnType<typeof setTimeout> | null }>();
  private _menuCloseHandler: ((e: MouseEvent) => void) | null = null;

  constructor(container: HTMLElement, private readonly hostedTurns = false) {
    this._container = container;
    this._buildToastContainer();
  }

  private _buildToastContainer(): void {
    const tc = document.createElement("div");
    tc.setAttribute("role", "status");
    tc.className = "dm-toast-container";
    this._toastContainer = tc;
    this._container.appendChild(tc);
  }

  showContextMenu(
    _userId: string,
    user: DeckMuxUser,
    position: { x: number; y: number },
    actions: ContextAction[],
    trigger?: HTMLElement | null,
  ): void {
    this.hideContextMenu();

    const menu = document.createElement("uterm-context-menu") as ContextMenu;
    menu.user = user;
    menu.setAttribute("role", "group");
    menu.tabIndex = -1;
    menu.setAttribute("aria-label", `Actions for ${user.name}`);
    menu.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        this.hideContextMenu();
        trigger?.focus();
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const buttons = Array.from(menu.shadowRoot?.querySelectorAll<HTMLButtonElement>("button:enabled") ?? []);
        if (!buttons.length) return;
        event.preventDefault();
        event.stopPropagation();
        const current = buttons.findIndex((button) => button === menu.shadowRoot?.activeElement);
        const delta = event.key === "ArrowDown" ? 1 : -1;
        buttons[(current + delta + buttons.length) % buttons.length]?.focus();
      }
    });
    menu.addEventListener("focusout", (event) => {
      if (event.relatedTarget && !menu.contains(event.relatedTarget as Node)) this.hideContextMenu();
    });
    menu.actions = actions.map((a) => ({
      ...a,
      onClick: () => {
        this.hideContextMenu();
        trigger?.focus();
        a.onClick();
      },
    }));
    menu.style.left = `${position.x}px`;
    menu.style.top = `${position.y}px`;

    this._menuTrigger = trigger ?? null;
    this._menuTrigger?.setAttribute("aria-expanded", "true");
    this._contextMenu = menu;
    this._container.appendChild(menu);

    // Adjust if menu overflows viewport
    requestAnimationFrame(() => {
      if (!menu.isConnected) return;
      const rect = menu.getBoundingClientRect();
      const clamp = (offset: number, limit: number) => Math.max(8, Math.min(offset, limit - 8));
      menu.style.left = `${clamp(position.x, window.innerWidth - rect.width)}px`;
      menu.style.top = `${clamp(position.y, window.innerHeight - rect.height)}px`;
      (menu.shadowRoot?.querySelector("button") ?? menu).focus({ preventScroll: true });
    });

    const closeHandler = (e: MouseEvent) => {
      if (!e.composedPath().includes(menu)) {
        this.hideContextMenu();
      }
    };
    this._menuCloseHandler = closeHandler;
    document.addEventListener("click", closeHandler, true);
  }

  hideContextMenu(): void {
    if (this._menuCloseHandler) {
      document.removeEventListener("click", this._menuCloseHandler, true);
      this._menuCloseHandler = null;
    }
    this._menuTrigger?.setAttribute("aria-expanded", "false");
    this._menuTrigger = null;
    this._contextMenu?.remove();
    this._contextMenu = null;
  }

  showRequestToast(fromName: string, fromColor: string, onAccept: () => void, onDeny: () => void): void {
    this._clearToastTimer();
    const toast = this._buildToast("dm-toast--request");

    const dot = document.createElement("span");
    dot.className = "dm-toast-dot";
    dot.style.background = fromColor;

    const msg = document.createElement("span");
    msg.className = "dm-toast-message";
    msg.textContent = `${fromName} wants control`;

    const actions = document.createElement("div");
    actions.className = "dm-toast-actions";

    const acceptBtn = document.createElement("button");
    acceptBtn.className = "dm-toast-btn dm-toast-btn--accept";
    acceptBtn.textContent = "Accept";
    acceptBtn.addEventListener("click", () => {
      this.hideToasts();
      onAccept();
    });

    const denyBtn = document.createElement("button");
    denyBtn.className = "dm-toast-btn dm-toast-btn--deny";
    denyBtn.textContent = "Deny";
    denyBtn.addEventListener("click", () => {
      this.hideToasts();
      onDeny();
    });

    actions.appendChild(acceptBtn);
    actions.appendChild(denyBtn);
    toast.appendChild(dot);
    toast.appendChild(msg);
    toast.appendChild(actions);

    this._toastContainer?.appendChild(toast);
    this._toastDismissTimer = setTimeout(() => this.hideToasts(), TOAST_AUTO_DISMISS_MS);
  }

  showTransferToast(toName: string, toColor: string): void {
    this._clearToastTimer();
    const toast = this._buildToast("dm-toast--transfer");

    const dot = document.createElement("span");
    dot.className = "dm-toast-dot";
    dot.style.background = toColor;

    const msg = document.createElement("span");
    msg.className = "dm-toast-message";
    msg.textContent = this.hostedTurns ? `Turn · ${toName}` : `Control transferred to ${toName}`;

    toast.appendChild(dot);
    toast.appendChild(msg);
    this._toastContainer?.appendChild(toast);
    this._toastDismissTimer = setTimeout(() => this.hideToasts(), TOAST_AUTO_DISMISS_MS);
  }

  showAutoTransferWarning(toName: string, secondsRemaining: number): void {
    this._clearToastTimer();
    this._stopCountdown();

    const toast = this._buildToast("dm-toast--warning");

    const msg = document.createElement("span");
    msg.className = "dm-toast-message";
    msg.textContent = this.hostedTurns ? `${toName} takes the next turn in ${secondsRemaining}s`
      : `Auto-transferring control to ${toName} in ${secondsRemaining}s`;

    const countdownBar = document.createElement("div");
    countdownBar.className = "dm-countdown-bar";
    const fill = document.createElement("div");
    fill.className = "dm-countdown-fill";
    fill.style.width = "100%";
    countdownBar.appendChild(fill);

    toast.appendChild(msg);
    toast.appendChild(countdownBar);
    this._toastContainer?.appendChild(toast);

    let remaining = secondsRemaining;
    this._countdownTimer = setInterval(() => {
      remaining -= 0.1;
      const pct = Math.max(0, (remaining / secondsRemaining) * 100);
      fill.style.width = `${pct}%`;
      if (remaining <= 0) this._stopCountdown();
    }, 100);
  }

  showAutoTransferComplete(toName: string): void {
    this._stopCountdown();
    this.hideToasts();
    this.showTransferToast(toName, "#6b7280");
  }

  hideToasts(): void {
    this._clearToastTimer();
    this._stopCountdown();
    if (this._toastContainer) {
      this._toastContainer.innerHTML = "";
    }
  }

  showKeystrokeQueue(userId: string, displayKeys: string, position: { x: number; y: number }): void {
    const existing = this._keystrokeEls.get(userId);
    if (existing) {
      if (existing.timer !== null) clearTimeout(existing.timer);
      existing.el.textContent = displayKeys;
      existing.el.style.left = `${position.x}px`;
      existing.el.style.top = `${position.y}px`;
      existing.timer = setTimeout(() => this.hideKeystrokeQueue(userId), KEYSTROKE_AUTO_HIDE_MS);
    } else {
      const el = document.createElement("div");
      el.className = "dm-keystroke-queue";
      el.textContent = displayKeys;
      el.style.left = `${position.x}px`;
      el.style.top = `${position.y}px`;
      el.dataset.userId = userId;
      this._container.appendChild(el);
      const timer = setTimeout(() => this.hideKeystrokeQueue(userId), KEYSTROKE_AUTO_HIDE_MS);
      this._keystrokeEls.set(userId, { el, timer });
    }
  }

  hideKeystrokeQueue(userId: string): void {
    const entry = this._keystrokeEls.get(userId);
    if (!entry) return;
    if (entry.timer !== null) clearTimeout(entry.timer);
    entry.el.remove();
    this._keystrokeEls.delete(userId);
  }

  destroy(): void {
    this.hideContextMenu();
    this.hideToasts();
    for (const [userId] of this._keystrokeEls) {
      this.hideKeystrokeQueue(userId);
    }
    this._toastContainer?.remove();
    this._toastContainer = null;
  }

  private _buildToast(extraClass: string): HTMLElement {
    const toast = document.createElement("div");
    toast.className = `dm-toast ${extraClass}`;
    return toast;
  }

  private _clearToastTimer(): void {
    if (this._toastDismissTimer !== null) {
      clearTimeout(this._toastDismissTimer);
      this._toastDismissTimer = null;
    }
  }

  private _stopCountdown(): void {
    if (this._countdownTimer !== null) {
      clearInterval(this._countdownTimer);
      this._countdownTimer = null;
    }
  }
}
