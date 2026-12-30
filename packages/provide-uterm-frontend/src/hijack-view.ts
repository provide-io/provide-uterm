//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { HijackState } from "./hijack-state.js";

/** One source for toolbar affordances, input routing and session-page guidance.
 * Advisory turns are separate from the socket's permission to type. */
export function sessionView(state: HijackState) {
  const connected = state.ws?.readyState === WebSocket.OPEN;
  const online = connected && state.workerOnline;
  const shared = state.inputMode === "open";
  const viewer = (state.serverRole ?? state.config.role) === "viewer";
  const mine = state.hijackedByMe;
  const canTake = !viewer && !shared && !mine && state.canHijack;
  const canInput = online && !viewer && (mine || (shared && !state.hijacked));
  const controls = { online, canInput, canTake, mine, shared };
  function view(level: string, text: string, guidance: string) {
    return { ...controls, level, text, guidance };
  }
  if (!connected) return view("bad", "Disconnected", "Input is paused while disconnected.");
  if (!online) {
    return state.wakingTimedOut
      ? view("bad", "Offline", "The terminal is offline. Ask the host to start it.")
      : view("warn", "Waking…", "Waiting for the terminal to come online.");
  }
  if (viewer) return view("live", "Watching", "You have read-only access. Ask the host for typing access.");
  if (mine) return view("live", "You have control", "Type in the terminal. Choose Release when you're finished.");
  if (state.hijacked) return view("warn", "Someone else has control", "You can watch while they type. Wait for them to release control.");
  if (shared) return view("live", "Connected (shared)", "Everyone can type. Switch to one person at a time to pass control.");
  return view("live", "Connected (watching)", canTake
    ? "Choose Take control to start typing."
    : "You can watch this session. Ask the host for typing access.");
}

export type SessionView = ReturnType<typeof sessionView>;
