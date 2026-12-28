//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * WebSocket lifecycle helpers extracted from ProvideHijack. These free
 * functions operate on a HijackState container and call back into the owning
 * widget via HijackHandlers for UI updates and message dispatch. Keeping these
 * out of the main class keeps hijack.ts focused on DOM/event wiring.
 */

import { getLogger } from "@provide-io/telemetry";
import { closeInfo, isFinalCloseCode } from "./connection-events.js";
import { _RECONNECT_ANIM_FRAMES, encodeWsFrame, utf8ByteLength } from "./hijack-codec.js";
import type { HijackHandlers, HijackState } from "./hijack-state.js";
import { whenClosed } from "./socket-refusal.js";

// Backoff schedule for reconnect attempts (seconds). Final value reused for all
// subsequent attempts.
const RECONNECT_DELAYS = [1, 2, 5, 10, 30] as const;
const WAKING_TIMEOUT_MS = 10_000;
const RECONNECT_ANIM_INTERVAL_MS = 80;
// Throttle for outbound consumption ACKs: at most one ack per window, carrying
// the cumulative bytes received so the DO can size its Tier-A backpressure
// window (see docs/decisions/ard-cloudflare-backpressure.md).
const ACK_THROTTLE_MS = 100;

export function resolveWsUrl(state: HijackState): string {
  const { config } = state;
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const url = config.wsUrl;
  if (url) {
    if (url.startsWith("/")) return `${proto}//${location.host}${url}`;
    return url;
  }
  const workerId = encodeURIComponent(config.workerId ?? "default");
  const prefix = config.wsPathPrefix;
  return `${proto}//${location.host}${prefix}/${workerId}/term`;
}

export function resolveHijackApiBase(state: HijackState): string {
  const workerId = encodeURIComponent(state.config.workerId ?? "default");
  return `/worker/${workerId}/hijack`;
}

export function withAuthToken(_state: HijackState, path: string): string {
  return path;
}

export function saveResumeToken(state: HijackState, token: string): void {
  try {
    sessionStorage.setItem(`uterm_resume_${state.workerId}`, token);
  } catch {
    getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: failed to persist resume token to sessionStorage (best-effort)");
  }
}

export function loadResumeToken(state: HijackState): string | null {
  try {
    return sessionStorage.getItem(`uterm_resume_${state.workerId}`);
  } catch (_) {
    return null;
  }
}

export async function restHijack(
  state: HijackState,
  action: "acquire" | "heartbeat" | "release" | "step",
  payload: Record<string, unknown> = {},
): Promise<Record<string, unknown> | null> {
  const headers = { "content-type": "application/json" };
  const base = resolveHijackApiBase(state);
  let path: string;
  if (action === "acquire") {
    path = `${base}/acquire`;
  } else {
    if (!state.restHijackId) return null;
    path = `${base}/${encodeURIComponent(state.restHijackId)}/${action}`;
  }
  const resp = await fetch(withAuthToken(state, path), {
    method: "POST",
    credentials: "include",
    headers,
    body: JSON.stringify(payload),
  });
  if (!resp.ok) return null;
  return (await resp.json()) as Record<string, unknown>;
}

export function wsSend(state: HijackState, obj: Record<string, unknown>): void {
  if (state.ws && state.ws.readyState === WebSocket.OPEN) {
    state.ws.send(encodeWsFrame(obj));
  }
}

export function clearHeartbeat(state: HijackState): void {
  if (state.heartbeatTimer) {
    clearInterval(state.heartbeatTimer);
    state.heartbeatTimer = null;
  }
}

/** Schedule a single throttled consumption ACK (Tier-A backpressure). */
export function scheduleAck(state: HijackState): void {
  if (state.ackTimer) return;
  state.ackTimer = setTimeout(() => {
    state.ackTimer = null;
    wsSend(state, { type: "ack", bytes: state.ackBytes });
  }, ACK_THROTTLE_MS);
}

export function clearAckTimer(state: HijackState): void {
  if (state.ackTimer) {
    clearTimeout(state.ackTimer);
    state.ackTimer = null;
  }
}

export function startHeartbeat(state: HijackState): void {
  clearHeartbeat(state);
  state.heartbeatTimer = setInterval(() => {
    if (!state.hijackedByMe) return;
    if (state.hijackControl === "rest") {
      restHijack(state, "heartbeat", { lease_s: 60 }).catch(() => {});
      return;
    }
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
    wsSend(state, { type: "heartbeat" });
  }, state.config.heartbeatInterval);
}

export function startReconnectAnim(state: HijackState): void {
  if (state.reconnectAnimTimer || !state.term) return;
  let i = 0;
  state.reconnectAnimTimer = setInterval(() => {
    if (!state.term) return;
    const ch = _RECONNECT_ANIM_FRAMES[i % _RECONNECT_ANIM_FRAMES.length] ?? "⠋";
    i++;
    try {
      state.term.write(`\x1b7\x1b[B\x1b[G\x1b[2;36m${ch}\x1b[0m\x1b8`);
    } catch {
      getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: term.write failed during reconnect animation (best-effort)");
    }
  }, RECONNECT_ANIM_INTERVAL_MS);
}

export function stopReconnectAnim(state: HijackState): void {
  if (!state.reconnectAnimTimer) return;
  clearInterval(state.reconnectAnimTimer);
  state.reconnectAnimTimer = null;
  if (state.term) {
    try {
      state.term.write("\x1b7\x1b[B\x1b[G \x1b8");
    } catch {
      getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: term.write failed clearing reconnect animation (best-effort)");
    }
  }
}

export function connectWs(state: HijackState, handlers: HijackHandlers): void {
  state.epoch++;
  // This connect supersedes any pending backoff reconnect.
  if (state.reconnectTimer) {
    clearTimeout(state.reconnectTimer);
    state.reconnectTimer = null;
  }
  if (state.ws) {
    // Detach before closing, so the old socket's close handler sees itself as
    // stale even where close() reports synchronously.
    const old = state.ws;
    state.ws = null;
    try {
      old.close();
    } catch {
      getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: ws.close() failed replacing stale socket (best-effort cleanup)");
    }
    handlers.onSocketReplaced?.();
  }
  // Do NOT reset _hijacked/_hijackedByMe here: the server confirms actual state
  // via 'hello'/'hijack_state' once the socket opens. Eager reset would briefly
  // re-enable the Hijack button even when another client holds the lock.
  // (State is correctly reset to false in ws.onclose when the connection drops.)

  let ws: WebSocket;
  let wasOpen = false;
  try {
    ws = new WebSocket(resolveWsUrl(state));
  } catch (e) {
    const err = e instanceof Error ? e : new Error(String(e));
    handlers.setStatus("bad", `Failed: ${err.message}`);
    return;
  }
  state.ws = ws;
  state.wsDecoder.reset();
  // New connection → the DO's per-socket sent counter restarts at 0.
  state.ackBytes = 0;
  clearAckTimer(state);

  ws.onopen = () => {
    if (ws !== state.ws) return; // stale handler — a newer socket replaced this one
    wasOpen = true;
    stopReconnectAnim(state);
    state.reconnectAttempt = 0;
    state.wakingTimedOut = false;
    if (state.wakingTimer) clearTimeout(state.wakingTimer);
    state.wakingTimer = setTimeout(() => {
      state.wakingTimer = null;
      if (!state.workerOnline && state.ws?.readyState === WebSocket.OPEN) {
        state.wakingTimedOut = true;
        handlers.updateStatus();
      }
    }, WAKING_TIMEOUT_MS);
    handlers.setStatus("warn", "Waking…");
    handlers.updateButtons();
    const storedToken = state.resumeToken ?? loadResumeToken(state);
    if (storedToken) {
      wsSend(state, { type: "resume", token: storedToken });
    }
    // The server coalesces joining browsers into one screen request.
    startHeartbeat(state);
    handlers.onSocketOpen?.();
  };

  ws.onmessage = (e: MessageEvent) => {
    try {
      const raw = typeof e.data === "string" ? (e.data as string) : String(e.data);
      // Count raw received bytes (pre-decode, matching the DO's per-frame
      // msg_len) and ACK on a throttle to drive Tier-A backpressure.
      state.ackBytes += utf8ByteLength(raw);
      scheduleAck(state);
      const frames = state.wsDecoder.feed(raw);
      for (const frame of frames) {
        const msg: Record<string, unknown> = frame.type === "data" ? { type: "term", data: frame.data } : frame.control;
        if (msg.type) {
          handlers.handleMessage(msg);
        }
      }
    } catch {
      // Either the stream is corrupt or this page failed to handle a good frame;
      // the status line cannot tell which, and the reconnect hides it.
      getLogger("provide.uterm.frontend").error({}, "ProvideHijack: closing the socket, a frame could not be handled");
      handlers.setStatus("bad", "Protocol error");
      try {
        ws.close();
      } catch {
        getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: ws.close() failed after protocol error (best-effort cleanup)");
      }
      return;
    }
  };

  ws.onclose = (event?: CloseEvent) => {
    if (ws !== state.ws) return; // stale handler from a replaced socket
    clearHeartbeat(state);
    clearAckTimer(state);
    if (state.wakingTimer) {
      clearTimeout(state.wakingTimer);
      state.wakingTimer = null;
    }
    state.wakingTimedOut = false;
    state.hijacked = false;
    state.hijackedByMe = false;
    state.canHijack = false;
    state.workerOnline = false;
    state.inputMode = "hijack";
    state.hijackControl = "ws";
    state.hijackStepSupported = true;
    state.restHijackId = null;
    // Do NOT clear resumeToken — needed for session resumption on reconnect.
    handlers.updateStatus();
    handlers.updateButtons();
    state.ws = null;
    // Tell the owner before any reconnect is scheduled; it (or a page listening
    // to it) may decide there is to be none. Without an owner hook, final close
    // codes still end the stream.
    const info = closeInfo(event);
    const epoch = state.epoch;
    whenClosed(ws.url, info, wasOpen, (status) => {
      // Disconnected, removed or reconnected while the server was asked.
      if (state.epoch !== epoch) return;
      const reconnect = handlers.onSocketClose ? handlers.onSocketClose(info, status) : !isFinalCloseCode(info.code);
      // A listener may have done the same; then this close no longer decides anything.
      if (state.epoch !== epoch) return;
      if (reconnect) {
        scheduleReconnect(state, handlers);
      } else {
        const over = handlers.refusal?.() ?? "Disconnected";
        handlers.setStatus("bad", isFinalCloseCode(info.code) ? "Access revoked" : over);
      }
    });
  };

  ws.onerror = () => {
    try {
      ws.close();
    } catch {
      getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: ws.close() failed in onerror handler (best-effort cleanup)");
    }
  };
}

export function scheduleReconnect(state: HijackState, handlers: HijackHandlers): void {
  if (state.reconnectTimer) return;
  const attempt = state.reconnectAttempt;
  const delaySec = RECONNECT_DELAYS[Math.min(attempt, RECONNECT_DELAYS.length - 1)] ?? 30;
  state.reconnectAttempt = attempt + 1;
  handlers.setStatus("bad", `Reconnecting in ${delaySec}s…`);
  startReconnectAnim(state);
  const epoch = state.epoch;
  state.reconnectTimer = setTimeout(() => {
    state.reconnectTimer = null;
    // Overtaken by a disconnect or a newer connect: leave it to them.
    if (state.epoch !== epoch || state.ws) return;
    connectWs(state, handlers);
  }, delaySec * 1000);
}

/** Cancel any pending backoff timer and reconnect immediately. */
export function nudgeReconnect(state: HijackState, handlers: HijackHandlers): void {
  if (state.ws && state.ws.readyState === WebSocket.CONNECTING) return;
  if (state.reconnectTimer) {
    clearTimeout(state.reconnectTimer);
    state.reconnectTimer = null;
    connectWs(state, handlers);
  }
}
