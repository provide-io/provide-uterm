//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { HijackState } from "./hijack-state.js";
import { wsSend } from "./hijack-websocket.js";

/** User input waits only when a different participant holds the advisory turn.
 * Older servers broadcast queued keys, so require support for private replay. */
export class TurnInput {
  private self = "";
  private owner = "";
  private replay = false;
  private confirm = true;

  reset(): void {
    this.owner = "";
    this.self = "";
    this.replay = false;
    this.confirm = true;
  }

  send(state: HijackState, data: string): void {
    if (this.self && this.owner && this.owner !== this.self) {
      if (this.allowed(state)) wsSend(state, { type: "queued_input", keys: data });
      return;
    }
    wsSend(state, { type: "input", data });
  }

  private allowed(state: HijackState): boolean {
    return (
      state.workerOnline &&
      state.ws?.readyState === WebSocket.OPEN &&
      (state.serverRole === "admin" || state.serverRole === "operator") &&
      (state.hijackedByMe || (state.inputMode === "open" && !state.hijacked))
    );
  }

  receive(state: HijackState, message: Record<string, unknown>): void {
    if (message.type === "presence_sync") {
      const config = message.config as Record<string, unknown> | undefined;
      if (typeof message.your_id === "string" && typeof config?.keystroke_replay_confirm === "boolean") {
        this.self = message.your_id;
        this.replay = config.keystroke_queue === "replay";
        this.confirm = config.keystroke_replay_confirm;
      }
      const users = Array.isArray(message.users) ? message.users : [];
      const owner = message.owner_id ?? users.find((user) => user?.is_owner === true)?.user_id;
      this.owner = typeof owner === "string" ? owner : "";
    } else if (message.type === "presence_leave" && message.user_id === this.owner) {
      this.owner = "";
    } else if (message.type === "control_transfer" && typeof message.to_user_id === "string") {
      this.owner = message.to_user_id;
      const keys = message.queued_keys;
      if (
        !this.replay ||
        !this.self ||
        this.owner !== this.self ||
        typeof keys !== "string" ||
        !keys ||
        !this.allowed(state)
      )
        return;
      const socket = state.ws;
      if (this.confirm && !window.confirm("Send the keys you typed while waiting for control?")) return;
      if (socket === state.ws && this.allowed(state)) wsSend(state, { type: "input", data: keys });
    }
  }

  workerChanged(): void {
    this.owner = "";
  }
}
