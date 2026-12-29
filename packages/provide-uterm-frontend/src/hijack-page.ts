//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { apiJson, requireElement, type SessionStatus } from "./server-common.js";
import type { UtermSessionElement } from "./session-element.js";

declare global {
  interface Window {
    demoHijack?: {
      widget: unknown;
      loadSession: () => Promise<void>;
      applyMode: () => Promise<void>;
      resetSession: () => Promise<void>;
      workerId: string;
    };
  }
}

class HijackDemoPage {
  readonly workerId: string;
  private readonly modeElement: HTMLSelectElement;
  private readonly statusElement: HTMLElement;
  private readonly noteElement: HTMLElement;
  readonly widget: unknown;

  constructor() {
    const params = new URLSearchParams(window.location.search);
    this.workerId = params.get("worker") || "demo-session";
    const appElement = requireElement<HTMLElement>("#app");
    this.modeElement = requireElement<HTMLSelectElement>("#demo-mode");
    this.statusElement = requireElement<HTMLElement>("#demo-session-status");
    this.noteElement = requireElement<HTMLElement>("#demo-session-note");
    const widget = document.createElement("uterm-session") as UtermSessionElement;
    widget.config = { workerId: this.workerId };
    appElement.appendChild(widget);
    // The element does not auto-connect (connectedCallback only initialises
    // state); open the WebSocket explicitly. config is set before append, so
    // connectedCallback already saw the right workerId.
    widget.connect();
    this.widget = widget;
    requireElement<HTMLButtonElement>("#demo-apply").addEventListener("click", () => {
      void this.applyMode();
    });
    requireElement<HTMLButtonElement>("#demo-reset").addEventListener("click", () => {
      void this.resetSession();
    });
  }

  async loadSession(): Promise<void> {
    try {
      const data = await apiJson<SessionStatus>(`/api/sessions/${encodeURIComponent(this.workerId)}`);
      this.modeElement.value = data.input_mode || "hijack";
      const state = data.input_mode === "open" ? "Input open to everyone" : "Exclusive input";
      const commands = document.getElementById("demo-commands");
      if (commands) commands.hidden = this.workerId !== "provide-shell" && this.workerId !== "demo-session";
      this.statusElement.textContent = `${data.display_name || "Session"} · ${this.workerId} · ${state}${data.lifecycle_state === "paused" ? " · paused" : ""}`;
      this.statusElement.classList.remove("error");
      this.noteElement.textContent = data.input_mode === "open"
        ? "Everyone can type. Switch to one person at a time to pass control between windows."
        : "Select Take control to type. Select Release to let someone else type.";
    } catch (error) {
      this.noteElement.textContent = "Check the session name in the URL or ask the host to start the session.";
      this.statusElement.textContent = `Session load failed: ${String(error)}`;
      this.statusElement.classList.add("error");
    }
  }

  async applyMode(): Promise<void> {
    try {
      await apiJson<SessionStatus>(`/api/sessions/${encodeURIComponent(this.workerId)}/mode`, "POST", {
        input_mode: this.modeElement.value,
      });
      await this.loadSession();
    } catch (error) {
      this.statusElement.textContent = `Mode switch failed: ${String(error)}`;
      this.statusElement.classList.add("error");
    }
  }

  async resetSession(): Promise<void> {
    try {
      await apiJson<SessionStatus>(`/api/sessions/${encodeURIComponent(this.workerId)}/restart`, "POST");
      await this.loadSession();
      this.noteElement.textContent = "Session reset.";
    } catch (error) {
      this.statusElement.textContent = `Reset failed: ${String(error)}`;
      this.statusElement.classList.add("error");
    }
  }
}

const page = new HijackDemoPage();
void page.loadSession();
window.demoHijack = {
  widget: page.widget,
  loadSession: () => page.loadSession(),
  applyMode: () => page.applyMode(),
  resetSession: () => page.resetSession(),
  workerId: page.workerId,
};
