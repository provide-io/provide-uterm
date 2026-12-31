//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { sessionLabel } from "./session-label.js";
import { demoInput, editDemo, isDemo } from "./demo-input.js";
import { getLogger } from "@provide-io/telemetry";
import { observeInterfaceTheme, terminalColors } from "./terminal-themes.js";
import { sessionView } from "./hijack-view.js";
import { SessionFollow } from "./session-element-follow.js";
import { TurnInput } from "./turn-input.js";
import { LitElement, html } from "lit";
import { hijackStyles } from "./session-element-styles.js";
import { property, query, state } from "lit/decorators.js";
import type { AnyFrame } from "./generated/frames.js";
import {
  type ApprovalPromptElement,
  registerApprovalPromptElement,
} from "./approval-prompt-element.js";
import { ConnectionEvents } from "./connection-events.js";
import {
  ControlChannelDecoder,
  type FitAddonInstance,
  type HijackConfig,
  type ResolvedConfig,
  type XTerminal,
} from "./hijack-codec.js";
import { type HijackHandlers, HijackState } from "./hijack-state.js";
import { MOBILE_KEYS } from "./hijack-ui.js";
import { SNAPSHOT_PREAMBLE, snapshotCursorRestore, snapshotRows } from "./snapshot-paint.js";
import { SEND_KEYS_HELP, unescapeSendKeys } from "./send-keys.js";
import { installTerminalAccess } from "./terminal-access.js";
import { safeLinkHandler } from "./terminal-links.js";
import {
  clearHeartbeat,
  connectWs,
  nudgeReconnect,
  restHijack,
  saveResumeToken,
  startHeartbeat,
  wsSend,
} from "./hijack-websocket.js";

/** The page's link to the stylesheet of xterm.js, beside the script the terminal comes from. */
const XTERM_STYLESHEET = 'link[rel~="stylesheet"][href*="/xterm.css"]';

type ValidatedHelloFrame = {
  type: "hello";
  can_hijack?: boolean | null;
  capabilities?: Record<string, unknown> | null;
  hijack_control?: string | null;
  hijack_step_supported?: boolean | null;
  hijacked?: boolean | null;
  hijacked_by_me?: boolean | null;
  input_mode?: string | null;
  resume_token?: string | null;
  /** True when the browser successfully reclaimed a prior session via resume token. */
  resumed?: boolean | null;
  role?: string | null;
  worker_online?: boolean | null;
};

type ValidatedHijackStateFrame = {
  type: "hijack_state";
  hijacked: boolean;
  input_mode?: string | null;
  owner?: string | null;
};

type ValidatedApprovalPendingFrame = {
  type: "approval_pending";
  command: string;
  expires_at: number;
  request_id: string;
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function optionalBoolean(value: Record<string, unknown>, key: string): boolean {
  return value[key] === undefined || value[key] === null || typeof value[key] === "boolean";
}

function optionalString(value: Record<string, unknown>, key: string): boolean {
  return value[key] === undefined || value[key] === null || typeof value[key] === "string";
}

function validateHelloFrame(value: unknown): ValidatedHelloFrame | null {
  if (!isRecord(value) || value.type !== "hello") return null;
  for (const key of [
    "can_hijack",
    "hijacked",
    "hijacked_by_me",
    "worker_online",
    "hijack_step_supported",
    "resumed",
  ]) {
    if (!optionalBoolean(value, key)) return null;
  }
  for (const key of ["input_mode", "role", "hijack_control", "resume_token"]) {
    if (!optionalString(value, key)) return null;
  }
  if (value.capabilities !== undefined && value.capabilities !== null && !isRecord(value.capabilities)) return null;
  return value as ValidatedHelloFrame;
}

function validateHijackStateFrame(value: unknown): ValidatedHijackStateFrame | null {
  if (!isRecord(value) || value.type !== "hijack_state") return null;
  if (typeof value.hijacked !== "boolean") return null;
  if (!optionalString(value, "owner") || !optionalString(value, "input_mode")) return null;
  return value as ValidatedHijackStateFrame;
}

function validateApprovalPendingFrame(value: unknown): ValidatedApprovalPendingFrame | null {
  if (!isRecord(value) || value.type !== "approval_pending") return null;
  if (typeof value.request_id !== "string") return null;
  if (typeof value.command !== "string") return null;
  if (typeof value.expires_at !== "number" || !Number.isFinite(value.expires_at)) return null;
  return value as ValidatedApprovalPendingFrame;
}

export class UtermSessionElement extends LitElement {
  @property({ type: Object }) config: Partial<HijackConfig> = {};
  @property({ type: Number }) uid = 0;
  /**
   * Terminal-only embed mode: when set (e.g. `<uterm-session chromeless>`), the
   * toolbar, input row, mobile keys and analysis panel are not rendered, leaving
   * the terminal to fill the host. Reflected so external code (demo recorders,
   * embedders) can toggle it with `setAttribute("chromeless", "")` regardless of
   * how the element was mounted. A client-only render flag — not a wire field.
   */
  @property({ type: Boolean, reflect: true }) chromeless = false;

  @state() private _statusLevel = "bad";
  @state() private _statusText = "Connecting…";
  @state() private _mobileKeysVisible = false;
  @state() private _demo = false;
  @state() private _promptId = "";
  @state() private _analysisText = "";
  @state() private _analysisOpen = false;
  @state() private _pendingApproval: { id: string; command: string; expiresAt: number } | null = null;
  private readonly _follow = new SessionFollow(() => this.requestUpdate());

  @query("#terminal") terminalElement!: HTMLElement;
  @query("#inputfield") inputField!: HTMLInputElement;

  /** Public `uterm:connection` / `uterm:close` events; see connection-events.ts. */
  private readonly _events = new ConnectionEvents(this);
  private _resolvedConfig!: ResolvedConfig;
  private readonly _turn = new TurnInput();
  private _hijackState!: HijackState;
  private _handlers!: HijackHandlers;

  private _fitAddon: FitAddonInstance | null = null;
  private _ro: ResizeObserver | null = null;
  private _activityFlashTimer: ReturnType<typeof setTimeout> | null = null;
  /** Clears the brief "Resumed" status after a successful resume-token reclaim. */
  private _resumeFlashTimer: number | null = null;
  /** The size the last `uterm:geometry` announced; 0 until a snapshot names one. */
  private _lastCols = 0;
  private _lastRows = 0;

  static override styles = [hijackStyles];

  /**
   * The page's stylesheet of xterm.js ends at this shadow root, and without it
   * xterm shows the box it types into and the letters it measures. The copy of
   * the page's link brings the same file: its version, its hash, its origin.
   */
  protected override createRenderRoot(): HTMLElement | DocumentFragment {
    const root = super.createRenderRoot();
    const link = this.ownerDocument.querySelector<HTMLLinkElement>(XTERM_STYLESHEET);
    if (link) root.append(link.cloneNode());
    return root;
  }

  // Provide public API mirroring original ProvideHijack
  get terminal(): XTerminal | null {
    return this._hijackState?.term ?? null;
  }

  /**
   * Whether the element's socket is open right now. Changes are announced by
   * the `uterm:connection` event; closes, with their code, by `uterm:close`.
   */
  get connected(): boolean {
    return this._events.connected;
  }

  private stopTheme: (() => void) | undefined;
  private removeTerminalAccess: (() => void) | undefined;

  override connectedCallback() {
    super.connectedCallback();
    this.addEventListener("keydown", this._historyEscape);
    this._init();
  }

  override disconnectedCallback() {
    super.disconnectedCallback();
    this.removeEventListener("keydown", this._historyEscape);
    this.disconnect();
    this.dispose();
  }

  private _init() {
    // A new worker gets a new terminal, which has been told no size yet.
    this._lastCols = 0;
    this._lastRows = 0;
    this._resolvedConfig = {
      wsUrl: this.config.wsUrl,
      workerId: this.config.workerId,
      wsPathPrefix: this.config.wsPathPrefix ?? "/ws/browser",
      authToken: this.config.authToken,
      title: this.config.title,
      showInput: this.config.showInput ?? true,
      showAnalysis: this.config.showAnalysis ?? true,
      heartbeatInterval: this.config.heartbeatInterval ?? 5000,
      mobileKeys: this.config.mobileKeys ?? true,
      role: this.config.role,
      onResize: this.config.onResize,
      onPresenceMessage: this.config.onPresenceMessage,
      approvalUxMode: this.config.approvalUxMode ?? "auto",
    };

    this._hijackState = new HijackState(
      this._resolvedConfig,
      this.config.workerId ?? "default",
      new ControlChannelDecoder(),
    );

    this._handlers = {
      setStatus: (level, text) => {
        this._statusLevel = level;
        this._statusText = text;
      },
      updateStatus: () => this._updateStatus(),
      updateButtons: () => this.requestUpdate(),
      handleMessage: (msg) => this._handleMessage(msg),
      onSocketOpen: () => this._events.opened(),
      onSocketReplaced: () => this._events.dropped(),
      onSocketClose: (info, status) => this._events.closed(info, status),
      refusal: () => this._events.refusal,
    };
  }

  connect(): void {
    // config may be assigned AFTER the element mounts (e.g. React renders the
    // <uterm-session> tag, then sets .config and calls connect() in an effect),
    // so _init() ran with the default workerId. Re-resolve if the workerId now
    // differs — but not on a plain reconnect (config unchanged), which must keep
    // the existing HijackState (resume token, reconnect counters, …).
    if (this._hijackState && this.config.workerId && this._hijackState.workerId !== this.config.workerId) {
      this._init();
    }
    if (this._hijackState && this._handlers) {
      connectWs(this._hijackState, this._handlers);
    }
  }

  disconnect(): void {
    if (!this._hijackState) return;
    this._clearResumeFlash();
    this._follow.detach();
    // Overrides any close handler mid-dispatch or backoff timer still pending.
    this._hijackState.epoch++;
    clearHeartbeat(this._hijackState);
    if (this._ro) {
      this._ro.disconnect();
      this._ro = null;
    }
    if (this._hijackState.reconnectTimer) {
      clearTimeout(this._hijackState.reconnectTimer);
      this._hijackState.reconnectTimer = null;
    }
    if (this._hijackState.ws) {
      // Detach first: a close this side asked for is not a drop to recover from.
      const ws = this._hijackState.ws;
      this._hijackState.ws = null;
      try {
        ws.close();
      } catch {
        getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: ws.close() failed during disconnect (best-effort cleanup)");
      }
    }
    this._events.dropped();
  }

  dispose(): void {
    this.stopTheme?.();
    this.stopTheme = undefined;
    this.removeTerminalAccess?.();
    this.removeTerminalAccess = undefined;
    if (!this._hijackState) return;
    this.disconnect();
    this._pendingApproval = null;
    document.fonts?.removeEventListener("loadingdone", this._refitForFonts);
    if (this._activityFlashTimer) {
      clearTimeout(this._activityFlashTimer);
      this._activityFlashTimer = null;
    }
    if (this._hijackState.term) {
      this._hijackState.term.dispose();
      this._hijackState.term = null;
    }
    this._fitAddon = null;
    this.remove();
  }

  sendControlMessage(msg: Record<string, unknown>): void {
    wsSend(this._hijackState, msg);
  }

  private readonly _fit = (): void => {
    try {
      this._fitAddon?.fit();
      const term = this._hijackState.term;
      if (term && term.cols > 0 && term.rows > 0) this._resolvedConfig.onResize?.(term.cols, term.rows);
    } catch {
      getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: fit() failed (best-effort resize)");
    }
  };

  /**
   * A webfont arrived. xterm measured its cells with the fallback font and does
   * so again only when a font option changes, so change one and put it back;
   * otherwise the taller cells push the last rows out of the box.
   */
  private readonly _refitForFonts = (): void => {
    const options = this._hijackState.term?.options;
    if (!options) return;
    const family = options.fontFamily;
    options.fontFamily = "monospace";
    options.fontFamily = family;
    this._fit();
  };

  private _ensureTerm(): XTerminal {
    if (this._hijackState.term) return this._hijackState.term;
    // biome-ignore lint/suspicious/noExplicitAny: window global access
    const terminalCtor = (window as any).Terminal as (new (opts: Record<string, unknown>) => XTerminal) | undefined;
    if (!terminalCtor) throw new Error("xterm.js not loaded");

    const termDiv = this.terminalElement;
    if (!termDiv) throw new Error("terminal container not found");
    const term = new terminalCtor({
      convertEol: false,
      cursorBlink: true,
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
      fontSize: 13,
      theme: terminalColors(),
      allowTransparency: true,
      scrollback: 10000,
      scrollOnUserInput: true,
      // Without this xterm follows any URI an OSC 8 sequence names, `javascript:`
      // included, so the far end of the terminal chooses what the page runs.
      linkHandler: safeLinkHandler(),
    });
    this._hijackState.term = term;
    term.open(termDiv);
    this.stopTheme = observeInterfaceTheme(() => { term.options.theme = terminalColors(); });
    this.removeTerminalAccess = installTerminalAccess(termDiv, term);
    term.focus();

    if (term.onScroll) {
      term.onScroll((viewportY: number) => {
        const rows = this._hijackState.term?.rows ?? 25;
        const totalLines = (this._hijackState.term?.buffer?.active?.length as number | undefined) ?? rows;
        this._follow.scroll(viewportY, rows, totalLines);
        // Never rebroadcast a remote movement, even when both users follow.
        if (!this._resolvedConfig.onPresenceMessage || this._follow.active) return;
        this.dispatchEvent(
          new CustomEvent("uterm:scroll", { bubbles: false, detail: { viewportY, rows, totalLines } }),
        );
      });
    }

    // biome-ignore lint/suspicious/noExplicitAny: window global access
    const fitAddonGlobal = ((window as any).FitAddon ?? (globalThis as any).FitAddon) as
      | { FitAddon: new () => FitAddonInstance }
      | undefined;
    if (fitAddonGlobal) {
      this._fitAddon = new fitAddonGlobal.FitAddon();
      term.loadAddon(this._fitAddon);
      requestAnimationFrame(this._fit);
      this._ro = new ResizeObserver(this._fit);
      this._ro.observe(termDiv);
      document.fonts?.addEventListener("loadingdone", this._refitForFonts);
    }

    // biome-ignore lint/suspicious/noExplicitAny: window global access
    const webLinksAddonGlobal = (window as any).WebLinksAddon ?? (globalThis as any).WebLinksAddon;
    if (webLinksAddonGlobal) {
      try {
        term.loadAddon(new webLinksAddonGlobal.WebLinksAddon());
      } catch {
        getLogger("provide.uterm.frontend").warn({}, "ProvideHijack: WebLinksAddon failed to load (optional addon, skipping)");
      }
    }

    // Forward keyboard input to WS when hijacked or in open mode.
    term.onData((data: string) => {
      if (!this._hijackState.ws || this._hijackState.ws.readyState !== WebSocket.OPEN) {
        nudgeReconnect(this._hijackState, this._handlers);
        return;
      }
      if (!sessionView(this._hijackState).canInput) return;
      this._follow.detach();
      if (this._demo && !this.chromeless && this._resolvedConfig.showInput) {
        editDemo(this.renderRoot, data);
        return;
      }
      // Show activity indicator (no local echo — let server echo drive the display).
      this._showActivityIndicator();
      this._turn.send(this._hijackState, data);
    });

    return term;
  }

  private _showActivityIndicator(): void {
    const dot = this.shadowRoot?.getElementById("dot");
    if (!dot) return;

    if (this._activityFlashTimer) clearTimeout(this._activityFlashTimer);
    dot.classList.add("activity-flash");

    this._activityFlashTimer = setTimeout(() => {
      dot.classList.remove("activity-flash");
      this._activityFlashTimer = null;
    }, 200);
  }

  private _handleMessage(rawMsg: Record<string, unknown>): void {
    if (rawMsg.type === "auto_transfer_warning") {
      this._resolvedConfig.onPresenceMessage?.(rawMsg);
      return;
    }
    const msg = rawMsg as AnyFrame;
    const state = this._hijackState;
    switch (msg.type) {
      case "term":
        this._demo = false;
        this._workerActive();
        if (msg.data) {
          try {
            this._ensureTerm().write(msg.data);
          } catch {
            getLogger("provide.uterm.frontend").warn({}, "ProvideHijack: term write failed for 'term' frame");
          }
        }
        break;

      case "snapshot": {
        this._workerActive();
        const promptDetected = msg.prompt_detected as { prompt_id?: string } | null | undefined;
        this._promptId = promptDetected?.prompt_id ?? "";
        this._demo = isDemo(promptDetected, msg.screen);
        try {
          const t = this._ensureTerm();
          // The session's size, for a page that sizes its terminal itself.
          // After _ensureTerm, not before: on a view's first snapshot the
          // terminal does not exist until then, and a listener that resizes
          // `element.terminal` would find null -- with the size already
          // recorded as seen, so no later snapshot would announce it again.
          // Before the paint, so the screen lands in a terminal of its size.
          // Positive whole numbers only: NaN would differ from itself and
          // announce on every snapshot, and 0 or a fraction is no size.
          const cols = msg.cols;
          const rows = msg.rows;
          if (
            typeof cols === "number" &&
            typeof rows === "number" &&
            Number.isInteger(cols) &&
            Number.isInteger(rows) &&
            cols > 0 &&
            rows > 0 &&
            (cols !== this._lastCols || rows !== this._lastRows)
          ) {
            this._lastCols = cols;
            this._lastRows = rows;
            this.dispatchEvent(new CustomEvent("uterm:geometry", { detail: { cols, rows } }));
          }
          const screen = msg.screen ?? "";
          t.write(SNAPSHOT_PREAMBLE);
          t.write(snapshotRows(screen));
          // The live stream resumes from the snapshot's cursor, not from
          // wherever the painted rows ended; see snapshot-paint.ts.
          const restore = snapshotCursorRestore(screen, msg.cursor);
          if (restore) t.write(restore);
        } catch {
          getLogger("provide.uterm.frontend").warn({}, "ProvideHijack: snapshot write failed");
        }
        break;
      }

      case "analysis": {
        this._analysisText = msg.formatted ?? "(no analysis)";
        this._analysisOpen = true;
        break;
      }

      case "hello": {
        const hello = validateHelloFrame(rawMsg);
        if (!hello) break;
        const msg = hello;
        if (!msg.resumed) this._turn.reset();
        state.canHijack = !!msg.can_hijack;
        state.hijacked = !!msg.hijacked;
        state.hijackedByMe = !!msg.hijacked_by_me;
        state.workerOnline = !!msg.worker_online;
        if (msg.input_mode) state.inputMode = msg.input_mode;
        if (msg.role) state.serverRole = msg.role;
        const caps = msg.capabilities;
        const capsHijackControl = caps?.hijack_control as string | undefined;
        const capsHijackStep = caps?.hijack_step_supported as boolean | undefined;
        state.hijackControl = msg.hijack_control ?? capsHijackControl ?? "ws";
        const stepSupported = msg.hijack_step_supported ?? capsHijackStep;
        state.hijackStepSupported = stepSupported !== false;
        if (msg.resume_token) {
          state.resumeToken = msg.resume_token;
          saveResumeToken(state, msg.resume_token);
        }
        // Session reclaimed after browser reconnect (CF resume token) — brief chrome.
        this._clearResumeFlash();
        if (msg.resumed === true) {
          this._handlers.setStatus("live", "Resumed");
          this._resumeFlashTimer = window.setTimeout(() => {
            this._resumeFlashTimer = null;
            this._updateStatus();
            this.requestUpdate();
          }, 2500);
        }
        this._updateStatus();
        this.requestUpdate();
        break;
      }

      case "worker_connected":
        this._turn.workerChanged();
        if (state.wakingTimer) {
          clearTimeout(state.wakingTimer);
          state.wakingTimer = null;
        }
        state.wakingTimedOut = false;
        state.workerOnline = true;
        this._updateStatus();
        this.requestUpdate();
        break;

      case "hijack_state": {
        const hijackState = validateHijackStateFrame(rawMsg);
        if (!hijackState) break;
        const msg = hijackState;
        state.hijacked = msg.hijacked;
        state.hijackedByMe = msg.owner === "me";
        if (!state.hijackedByMe) state.restHijackId = null;
        if (msg.input_mode) state.inputMode = msg.input_mode;
        if (state.hijackedByMe) {
          startHeartbeat(state);
        } else {
          clearHeartbeat(state);
        }
        this._updateStatus();
        this.requestUpdate();
        break;
      }

      case "worker_disconnected":
        this._demo = false;
        this._turn.workerChanged();
        if (state.wakingTimer) {
          clearTimeout(state.wakingTimer);
          state.wakingTimer = null;
        }
        state.wakingTimedOut = true;
        state.workerOnline = false;
        state.hijacked = false;
        state.hijackedByMe = false;
        clearHeartbeat(state);
        this._updateStatus();
        this.requestUpdate();
        break;

      case "input_mode_changed": {
        if (msg.input_mode) state.inputMode = msg.input_mode;
        this._updateStatus();
        this.requestUpdate();
        break;
      }

      case "heartbeat_ack":
        break;

      case "approval_pending": {
        const pending = validateApprovalPendingFrame(rawMsg);
        if (!pending) break;
        this._pendingApproval = {
          id: pending.request_id,
          command: pending.command,
          expiresAt: pending.expires_at,
        };
        break;
      }

      case "approval_resolved":
        this._pendingApproval = null;
        break;

      case "error": {
        const message = msg.message ?? "unknown";
        if (message === "Buffer overflow — input dropped") {
          this._handlers.setStatus("bad", message);
        } else {
          this._handlers.setStatus("bad", `Error: ${message}`);
        }
        if (message.toLowerCase().includes("ownership mismatch")) {
          wsSend(state, { type: "snapshot_req" });
        }
        break;
      }

      case "presence_sync":
      case "presence_update":
      case "presence_leave":
      case "control_transfer":
        this._follow.receive(state.term, rawMsg);
        this._turn.receive(state, rawMsg);
        this._resolvedConfig.onPresenceMessage?.(rawMsg);
        break;
    }
  }

  private _workerActive() {
    if (this._hijackState.workerOnline) return;
    this._hijackState.workerOnline = true;
    this._updateStatus();
  }

  private _clearResumeFlash() {
    if (this._resumeFlashTimer !== null) window.clearTimeout(this._resumeFlashTimer);
    this._resumeFlashTimer = null;
  }

  private _updateStatus(): void {
    const view = sessionView(this._hijackState);
    if (!this._hijackState.ws || this._hijackState.ws.readyState !== WebSocket.OPEN) {
      this._clearResumeFlash();
      this._follow.detach();
    }
    if (view.canInput && this.shadowRoot?.activeElement?.id === "hijack") this.terminal?.focus();
    if (!view.mine && this.shadowRoot?.activeElement?.id === "release") this.terminal?.focus();
    // The transient resume label must never defer changes to actual permissions.
    if (this._resumeFlashTimer === null) this._handlers.setStatus(view.level, view.text);
    this.dispatchEvent(new CustomEvent("uterm:session-view", { detail: view }));
  }

  private async _toggleKeys() {
    this._mobileKeysVisible = !this._mobileKeysVisible;
    await this.updateComplete;
    if (this._mobileKeysVisible && this._resolvedConfig.showInput) this.inputField?.focus();
    else this.terminal?.focus();
  }

  private readonly _historyEscape = (event: KeyboardEvent): void => {
    // Escape always belongs to the terminal when typing (including Vim and tmux).
    if (event.key !== "Escape" || event.defaultPrevented || !this._follow.label) return;
    const path = event.composedPath();
    if (path.includes(this.terminalElement) || path.includes(this.inputField)) return;
    if (!path.some(el => el instanceof Element && el.matches(".history, .dm-bar-host"))) return;
    event.preventDefault();
    this._follow.live(this.terminal);
  };

  private _scrollKey(event: KeyboardEvent) {
    if (["PageUp", "PageDown", "Home", "End"].includes(event.key)) this._follow.detach();
  }

  private _effectiveRole(): string | undefined {
    return this._hijackState.serverRole ?? this._resolvedConfig.role;
  }

  private _getEffectiveUxMode(): "modal" | "statusbar" {
    const mode = this._resolvedConfig.approvalUxMode;
    if (mode === "auto") {
      return this._effectiveRole() === "admin" ? "modal" : "statusbar";
    }
    return mode;
  }

  private async _handleApprovalAction(e: CustomEvent) {
    if (!this._pendingApproval) return;
    const action = e.detail as "approve" | "reject";
    const el = this.shadowRoot?.querySelector("uterm-approval-prompt") as ApprovalPromptElement | null;
    const btn = el?.shadowRoot?.querySelector(`.hijack-btn-${action}`) as HTMLButtonElement | null;
    if (btn) {
      btn.disabled = true;
      btn.textContent = "Sending...";
    }

    try {
      const url = `${location.origin}/api/approvals/${this._pendingApproval.id}/${action}`;
      const resp = await fetch(url, { method: "POST", credentials: "include" });
      if (!resp.ok) {
        throw new Error(`Failed to ${action}: ${resp.statusText}`);
      }
    } catch {
      getLogger("provide.uterm.frontend").error({ event: "approval_request_failed" });
      if (btn) {
        btn.disabled = false;
        btn.textContent = action.charAt(0).toUpperCase() + action.slice(1);
      }
      this._handlers.setStatus("bad", `Failed to ${action} command`);
    }
  }

  private _handleApprovalExpired() {
    this._pendingApproval = null;
  }

  private _doHijack() {
    const state = this._hijackState;
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
    if (state.hijackControl === "rest") {
      restHijack(state, "acquire", { owner: "dashboard", lease_s: 60 })
        .then((data) => {
          if (data && typeof data.hijack_id === "string") state.restHijackId = data.hijack_id;
        })
        .finally(() => wsSend(state, { type: "snapshot_req" }));
      return;
    }
    wsSend(state, { type: "hijack_request" });
  }

  private _doStep() {
    const state = this._hijackState;
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
    if (!state.hijackedByMe) return;
    if (state.hijackControl === "rest") {
      restHijack(state, "step").catch(() => {});
    } else {
      wsSend(state, { type: "hijack_step" });
    }
    for (const ms of [250, 1000]) {
      setTimeout(() => {
        if (state.ws && state.ws.readyState === WebSocket.OPEN) wsSend(state, { type: "snapshot_req" });
      }, ms);
    }
    for (const ms of [450, 1200]) {
      setTimeout(() => {
        if (state.ws && state.ws.readyState === WebSocket.OPEN) wsSend(state, { type: "analyze_req" });
      }, ms);
    }
  }

  private _doRelease() {
    const state = this._hijackState;
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
    if (state.hijackControl === "rest") {
      restHijack(state, "release")
        .then(() => {
          state.restHijackId = null;
        })
        .finally(() => wsSend(state, { type: "snapshot_req" }));
      return;
    }
    wsSend(state, { type: "hijack_release" });
  }

  private _doResync() {
    const state = this._hijackState;
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
    wsSend(state, { type: "snapshot_req" });
  }

  private _doAnalyze() {
    const state = this._hijackState;
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
    if (!state.hijackedByMe) return;
    wsSend(state, { type: "analyze_req" });
  }

  private _sendInput() {
    const raw = this.inputField?.value;
    const state = this._hijackState;
    if (!raw || !sessionView(state).canInput) return;
    this._follow.detach();
    const data = unescapeSendKeys(raw);
    this._showActivityIndicator();
    this._turn.send(state, data);
    this.inputField.value = "";
    try {
      this._ensureTerm().focus();
    } catch {
      getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: focus() failed after input send (best-effort UX)");
    }
  }

  private _onInputKeydown(e: KeyboardEvent) {
    if (e.key === "Enter" && !e.isComposing) {
      e.preventDefault();
      this._sendInput();
    }
  }

  private _sendMkey(data: string) {
    const state = this._hijackState;
    if (!sessionView(state).canInput) return;
    this._follow.detach();
    this._showActivityIndicator();
    this._turn.send(state, data);
  }

  override render() {
    const state = this._hijackState;
    if (!state) return html``;
    const worker = state.workerId;
    const title = this._resolvedConfig.title ?? sessionLabel(worker);

    const { online, canTake, mine, canInput } = sessionView(state);
    const retry = state.reconnectTimer !== null;
    const keys = this._resolvedConfig.mobileKeys;
    const field = this._resolvedConfig.showInput;
    const history = this._follow.label;
    // Terminal-only embed: skip every chrome surface and let the terminal fill
    // the host (`.hijack-terminal` is already flex:1 inside the column :host).
    const chrome = !this.chromeless;

    return html`
      ${
        chrome
          ? html`
      <div class="hijack-toolbar" role="group" aria-label="Session controls">
        <div class="session-context">
        <span class="hijack-title" title=${this._promptId ? `${worker} · ${this._promptId}` : worker}>${title}</span>
        <span class="hijack-status ${this._statusLevel} ${retry ? "retry" : ""}" role="status">
          <span class="hijack-status-dot ${this._statusLevel}" id="dot"></span>
          <span id="statustext">${this._statusText}</span>
        </span>
      ${history && online ? html`
        <div class="history">
          <span title=${history}>${history}</span>
          ${this._follow.active ? html`<button class="hbtn" @click=${() => this._follow.detach()} aria-label="Stop following" title="Stop following">×</button>` : ""}
          <button class="hbtn" id="returnlive" title="Return to live output (Esc in viewing controls)" @click=${() => this._follow.live(state.term)} aria-label="Return to live">↓ Live</button>
        </div>` : ""}
        </div>
        <div class="hijack-controls">
          <button class="hbtn primary" id="hijack" ?hidden=${!canTake}
            .disabled=${!online || !canTake || state.hijacked}
            @click=${this._doHijack} title="Take exclusive control">Take control</button>
          <button class="hbtn danger" id="release" ?hidden=${!mine}
            .disabled=${!online || !mine}
            @click=${this._doRelease} title="Let another person take control">Release</button>
          <button class="hbtn" id="step" ?hidden=${!mine || !state.hijackStepSupported}
            .disabled=${!online || !mine || !state.hijackStepSupported}
            @click=${this._doStep} title="Send one step, then pause">Step</button>
          <button class="hbtn" id="analyze" ?hidden=${!mine || !this._resolvedConfig.showAnalysis}
            .disabled=${!online || !mine}
            @click=${this._doAnalyze} title="Describe the terminal screen">Analyze</button>
          <button class="hbtn" id="resync" ?hidden=${retry} .disabled=${!online}
            @click=${this._doResync} title="Refresh terminal without restarting the session">Refresh</button>
          <button class="hbtn primary" id="reconnect" ?hidden=${!retry}
            @click=${() => nudgeReconnect(state, this._handlers)}>Reconnect now</button>
          <button class="hbtn" id="kbdtoggle"
            ?hidden=${this._demo || !(field || keys) || !canInput}
            aria-expanded=${String(this._mobileKeysVisible)} aria-controls=${keys ? "inputrow mobilekeys" : "inputrow"}
            @click=${this._toggleKeys} title="Show keyboard controls and send text">Keys</button>
        </div>
        <span class="hijack-prompt" id="prompt" title="Current prompt ID">${this._promptId ? `prompt: ${this._promptId}` : ""}</span>
      </div>`
          : ""
      }
      <div class="hijack-terminal" id="terminal"
        @deckmux:follow_view=${(event: CustomEvent) => this._follow.follow(state.term, event.detail)}
        @deckmux:jump_to_view=${() => this._follow.detach()}
        @wheel=${() => this._follow.detach()} @touchmove=${() => this._follow.detach()}
        @pointerdown=${(e: PointerEvent) => {
          if (e.target instanceof Element && e.target.closest(".scrollbar, .xterm-viewport")) this._follow.detach();
        }}
        @keydown=${this._scrollKey}></div>

      ${
        chrome && field && this._demo && canInput
          ? demoInput(text => {
              if (!sessionView(state).canInput || !this._demo) return;
              this._follow.detach();
              this._turn.send(state, text);
            })
          : chrome && !this._demo ? html`
      <div class="hijack-input-row ${canInput && field ? "visible" : ""} ${this._mobileKeysVisible ? "expanded" : ""}" id="inputrow">
        <input class="hijack-input-field" id="inputfield" aria-label="Send keystrokes" autocapitalize="off" autocorrect="off"
          placeholder="Send text · add &#92;r for Return" aria-describedby="sendhelp"
          title=${`Escapes: ${SEND_KEYS_HELP}. Anything else is sent as typed.`}
          autocomplete="off" spellcheck="false"
          @keydown=${this._onInputKeydown}>
        <button class="hbtn" type="button" popovertarget="sendhelp" aria-label="Special key reference">?</button>
        <div id="sendhelp" class="send-help" popover>
          Send types the text exactly as entered. Add <strong>&#92;r</strong> to press Return in the terminal.
          <code>${SEND_KEYS_HELP}</code>
          <button type="button" class="hbtn" popovertarget="sendhelp" popovertargetaction="hide">Done</button>
        </div>
        <button class="hijack-input-send" id="inputsend" @click=${this._sendInput}>Send</button>
      </div>`
          : ""
      }
      ${
        chrome && !this._demo && this._resolvedConfig.mobileKeys
          ? html`
        <div class="mobile-keys ${canInput && this._mobileKeysVisible ? "visible" : ""}" id="mobilekeys" role="group" aria-label="Special keys">
          ${MOBILE_KEYS.map((k) => html`<button class="mkey" @click=${() => this._sendMkey(k.data)}>${k.label}</button>`)}
        </div>
      `
          : ""
      }
      ${
        chrome && this._resolvedConfig.showAnalysis
          ? html`
        <details class="hijack-analysis" id="analysis" ?hidden=${!this._analysisText && !this._analysisOpen} ?open=${this._analysisOpen} @toggle=${(e: Event) => (this._analysisOpen = (e.target as HTMLDetailsElement).open)}>
          <summary>Analysis</summary>
          <pre id="analysistext">${this._analysisText}</pre>
        </details>
      `
          : ""
      }
      ${
        this._pendingApproval
          ? html`
        <uterm-approval-prompt
          .uid=${this.uid}
          .mode=${this._getEffectiveUxMode()}
          .isAdmin=${this._effectiveRole() === "admin"}
          .pendingApproval=${this._pendingApproval}
          @approval-action=${this._handleApprovalAction}
          @approval-expired=${this._handleApprovalExpired}
        ></uterm-approval-prompt>
      `
          : ""
      }
    `;
  }
}

export function registerUtermSessionElement(registry: CustomElementRegistry = customElements): void {
  registerApprovalPromptElement(registry);
  if (!registry.get("uterm-session")) {
    registry.define("uterm-session", UtermSessionElement);
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "uterm-session": UtermSessionElement;
  }
}
