//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { html, LitElement, type PropertyValues } from "lit";
import { property, state } from "lit/decorators.js";
import { ConnectionEvents, closeInfo } from "./connection-events.js";
import { demoInput, editDemo, isDemo } from "./demo-input.js";
import { ControlChannelDecoder, encodeWsFrame, utf8ByteLength } from "./hijack-codec.js";
import { SNAPSHOT_PREAMBLE, snapshotCursorRestore, snapshotRows } from "./snapshot-paint.js";
import { whenClosed } from "./socket-refusal.js";
import { installTerminalAccess } from "./terminal-access.js";
import { safeLinkHandler } from "./terminal-links.js";
import {
  buildSettingsPanelHtml,
  DEFAULTS,
  loadSettings,
  saveSettings,
  type TerminalConfig,
  type TerminalSettings,
} from "./terminal-settings.js";
import {
  applyColors,
  applyThemeClasses,
  asThemeName,
  interfaceBackground,
  observeInterfaceTheme,
  THEME_DEFAULTS,
  type ThemeName,
  terminalColors,
} from "./terminal-themes.js";

import { TerminalViewport } from "./terminal-viewport.js";
import type { XtermRuntime } from "./xterm-runtime.js";

const ACK_THROTTLE_MS = 100;

interface XtermLine {
  translateToString(trimRight?: boolean): string;
}

interface XtermBuffer {
  active: {
    viewportY?: number;
    baseY: number;
    cursorY: number;
    getLine(index: number): XtermLine | undefined;
  };
}

export interface XtermTerminal {
  readonly cols?: number;
  readonly rows?: number;
  options: {
    fontSize?: number;
    theme?: object;
  };
  buffer: XtermBuffer;
  resize(cols: number, rows: number): void;
  write(data: string): void;
  open(element: HTMLElement): void;
  focus(): void;
  dispose(): void;
  onScroll?(callback: (top: number) => void): unknown;
  scrollToLine?(line: number): void;
  onData(callback: (data: string) => void): void;
  attachCustomKeyEventHandler(callback: (event: KeyboardEvent) => boolean): void;
  loadAddon(addon: unknown): void;
}

interface XtermCtor {
  new (config: Record<string, unknown>): XtermTerminal;
}

export interface FitAddonInstance {
  fit(): void;
  proposeDimensions(): { cols: number; rows?: number } | undefined;
}

interface FitAddonCtor {
  new (): FitAddonInstance;
}

interface FitAddonGlobal {
  FitAddon: FitAddonCtor;
}

declare global {
  interface Window {
    Terminal?: XtermCtor;
    FitAddon?: FitAddonGlobal;
  }
}

let instanceCount = 0;

export class TerminalElement extends LitElement {
  @property({ type: Object }) config: TerminalConfig = {};
  @property({ type: Boolean }) connected = false;

  xterm?: XtermRuntime;
  readonly sizing = new TerminalViewport(() => this.fitWithMinCols(this.settings.cols));

  @state() private demo = false;
  private uid = ++instanceCount;
  private term: XtermTerminal | null = null;
  private fitAddon: FitAddonInstance | null = null;
  private settings: TerminalSettings = { ...DEFAULTS };
  private resizeObserver: ResizeObserver | null = null;
  private _firstDataWritten = false;
  /** Bytes received before xterm was constructed (WS can open in connect() before firstUpdated). */
  private _pendingWrites: string[] = [];

  private ws: WebSocket | null = null;
  /** Public `uterm:connection` / `uterm:close` events; see connection-events.ts. */
  private readonly events = new ConnectionEvents(this);
  /** Why it stopped, when that is because this person is not let in. */
  private refusal: string | null = null;
  /** Counts what it is told to do: an answer that was asked for before decides nothing. */
  private epoch = 0;
  private reconnectEnabled = false;
  private reconnectTimer: number | null = null;
  private readonly wsDecoder = new ControlChannelDecoder();
  private _ackBytes = 0;
  private _ackTimer: number | null = null;

  override createRenderRoot() {
    return this; // Render to light DOM to avoid shadow boundary issues with xterm
  }

  private stopTheme: (() => void) | undefined;
  private removeTerminalAccess: (() => void) | undefined;

  override connectedCallback() {
    super.connectedCallback();
    this.className = "provide-uterm";
    this.settings = loadSettings(this.config);
  }

  override disconnectedCallback() {
    super.disconnectedCallback();
    // A panel split reparents the element synchronously. Keep its transport
    // and xterm alive unless the element actually left the document.
    queueMicrotask(() => {
      if (!this.isConnected) this.dispose();
    });
  }

  override firstUpdated() {
    this.bindSettingsEvents();
    this.createTerminal();
    this.stopTheme = observeInterfaceTheme(() => {
      if (this.settings.followInterface) this.refreshColors();
    });
    document.fonts.ready.then(() => requestAnimationFrame(() => this.fitWithMinCols(this.settings.cols)));
  }

  override updated(changedProperties: PropertyValues) {
    if (changedProperties.has("connected")) {
      this.updateStatus(this.connected);
    }
  }

  private q<T extends Element>(id: string): T {
    const node = this.querySelector(`#${id}-${this.uid}`);
    if (!(node instanceof Element)) {
      throw new Error(`Missing terminal element: ${id}`);
    }
    return node as T;
  }

  private buildFrame(): import("lit").TemplateResult {
    const title = (this.config.title || "uTerm").toUpperCase();
    const label = this.config.title || "uTerm";
    return html`
      <div class="terminal-frame">
        <div class="frame-header">
          <span class="frame-header-title">${label}</span>
          <span class="frame-geometry" data-connection-info="1"></span>
          <div class="frame-status">
            <span class="status-dot" data-status-dot="1" role="status" aria-label="Connecting"></span>
            <span data-status-text="1">Connecting...</span>
          </div>
        </div>
        <div class="frame-titlebar">${title}</div>
        <div class="screen-inset">
          <div class="terminal-div" id="terminalDiv-${this.uid}"></div>
        </div>
        ${this.demo && this.connected ? demoInput((text) => this.sendData(text)) : ""}
        <div class="frame-statusbar">
          <span>ANSI Terminal</span>
          <div class="frame-statusbar-right">
            <div class="frame-status">
              <span class="status-dot" data-status-dot="1" role="status" aria-label="Connecting"></span>
              <span data-status-text="1">Connecting...</span>
            </div>
            <span data-connection-info="1">80×25</span>
          </div>
        </div>
        <div class="frame-bottom">
          <span class="frame-label">${label}</span>
          <div style="display:flex;align-items:center;gap:10px;">
            <div class="frame-status">
              <span class="status-dot" data-status-dot="1" role="status" aria-label="Connecting"></span>
              <span data-status-text="1">Connecting...</span>
            </div>
            <div class="led" data-led-indicator="1"></div>
          </div>
        </div>
      </div>`;
  }

  override render() {
    return html`
      ${buildSettingsPanelHtml(this.uid)}
      <div class="page-wrapper" id="pageWrapper-${this.uid}">
        <div class="frame-root" id="frameRoot-${this.uid}">
          ${this.buildFrame()}
        </div>
        <div class="loading" id="loadingScreen-${this.uid}">
          <div>
            <div class="loading-spinner"></div>
            Starting terminal…
          </div>
        </div>
      </div>
    `;
  }

  private applySettingsToUi(): void {
    this.querySelectorAll(".theme-btn").forEach((node) => {
      if (node instanceof HTMLElement) {
        const selected = node.dataset.theme === this.settings.theme;
        node.classList.toggle("active", selected);
        node.setAttribute("aria-pressed", String(selected));
      }
    });
    this.q<HTMLInputElement>("setCols").value = String(this.settings.cols);
    this.q<HTMLElement>("valCols").textContent = String(this.settings.cols);
    this.q<HTMLInputElement>("setRows").value = String(this.settings.rows);
    this.q<HTMLElement>("valRows").textContent = String(this.settings.rows);
    this.q<HTMLInputElement>("setFontSize").value = String(this.settings.fontSize);
    this.q<HTMLElement>("valFontSize").textContent = `${this.settings.fontSize}px`;
    this.q<HTMLInputElement>("followInterface").checked = !!this.settings.followInterface;
    this.q<HTMLInputElement>("fxScanlines").checked = this.settings.scanlines;
    this.q<HTMLInputElement>("fxVignette").checked = this.settings.vignette;
    this.q<HTMLInputElement>("fxGlow").checked = this.settings.glow;
  }

  private applyRuntimeSettings(): void {
    applyThemeClasses(this, this.settings.theme, this.settings);
    this.refreshColors();
    this.applySettingsToUi();
    saveSettings(this.settings);
    if (this.term !== null) {
      this.term.options.fontSize = this.settings.fontSize;
    }
    requestAnimationFrame(() => this.fitWithMinCols(this.settings.cols));
  }

  private bindSettingsEvents(): void {
    const overlay = this.q<HTMLElement>("settingsOverlay");
    const panel = this.q<HTMLElement>("settingsPanel");
    const gear = this.q<HTMLButtonElement>("gearBtn");
    const done = this.q<HTMLButtonElement>("closeSettings");
    const togglePanel = (open: boolean): void => {
      panel.classList.toggle("open", open);
      overlay.classList.toggle("open", open);
      gear.setAttribute("aria-expanded", String(open));
      const trigger = this.closest(".pane")?.querySelector<HTMLButtonElement>(".pane-preferences") ?? gear;
      trigger.setAttribute("aria-expanded", String(open));
      (open ? done : trigger).focus();
    };
    done.addEventListener("click", () => togglePanel(false));
    panel.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        togglePanel(false);
      } else if (event.key === "Tab") {
        const last = this.q<HTMLDetailsElement>("appearance").open ? this.q<HTMLInputElement>("fxGlow") : this.q<HTMLElement>("advanced");
        if (event.target === (event.shiftKey ? done : last)) {
          event.preventDefault();
          (event.shiftKey ? last : done).focus();
        }
      }
    });
    gear.addEventListener("click", () => togglePanel(!panel.classList.contains("open")));
    overlay.addEventListener("click", () => togglePanel(false));

    this.querySelectorAll(".theme-btn").forEach((node) => {
      if (!(node instanceof HTMLButtonElement)) return;
      node.addEventListener("click", () => {
        const nextTheme: ThemeName = asThemeName(node.dataset.theme);
        this.settings.theme = nextTheme;
        const themeDefaults = THEME_DEFAULTS[nextTheme];
        this.settings.scanlines = themeDefaults.scanlines;
        this.settings.vignette = themeDefaults.vignette;
        this.settings.glow = themeDefaults.glow;
        this.applyRuntimeSettings();
      });
    });

    const bindRange = (
      id: string,
      outputId: string,
      update: (value: string) => void,
      format: (value: string) => string,
    ): void => {
      const input = this.q<HTMLInputElement>(id);
      const output = this.q<HTMLElement>(outputId);
      input.addEventListener("input", () => {
        update(input.value);
        output.textContent = format(input.value);
        this.applyRuntimeSettings();
      });
    };

    bindRange(
      "setCols",
      "valCols",
      (value) => {
        this.settings.cols = Number(value);
      },
      (value) => value,
    );
    bindRange(
      "setRows",
      "valRows",
      (value) => {
        this.settings.rows = Number(value);
      },
      (value) => value,
    );
    bindRange(
      "setFontSize",
      "valFontSize",
      (value) => {
        this.settings.fontSize = Number(value);
      },
      (value) => `${value}px`,
    );

    const follow = this.q<HTMLInputElement>("followInterface");
    follow.addEventListener("change", () => {
      this.settings.followInterface = follow.checked;
      this.applyRuntimeSettings();
    });
    const pageBgInput = this.q<HTMLInputElement>("setPageBg");
    pageBgInput.addEventListener("input", () => {
      if (this.settings.followInterface) this.settings.termBg = interfaceBackground();
      this.settings.followInterface = false;
      this.settings.pageBg = pageBgInput.value;
      this.applyRuntimeSettings();
    });

    const termBgInput = this.q<HTMLInputElement>("setTermBg");
    termBgInput.addEventListener("input", () => {
      if (this.settings.followInterface) this.settings.pageBg = interfaceBackground();
      this.settings.followInterface = false;
      this.settings.termBg = termBgInput.value;
      this.applyRuntimeSettings();
    });

    const bindCheckbox = (id: string, update: (value: boolean) => void): void => {
      const input = this.q<HTMLInputElement>(id);
      input.addEventListener("input", () => {
        update(input.checked);
        this.applyRuntimeSettings();
      });
    };
    bindCheckbox("fxScanlines", (value) => {
      this.settings.scanlines = value;
    });
    bindCheckbox("fxVignette", (value) => {
      this.settings.vignette = value;
    });
    bindCheckbox("fxGlow", (value) => {
      this.settings.glow = value;
    });

    this.applyRuntimeSettings();
  }

  private fitWithMinCols(minCols: number): void {
    if (this.fitAddon === null || this.term === null) return;
    if (this.sizing.apply(this.q<HTMLElement>("terminalDiv"), this.term, this.settings.fontSize)) {
      this.updateGeometry();
      return;
    }
    const proposed = this.fitAddon.proposeDimensions();
    if (!proposed || proposed.cols <= 0) return;
    // A split can shrink the type. Restore it as space returns on zoom or close.
    const scale = Math.min(proposed.cols / minCols, (proposed.rows ?? Infinity) / this.settings.rows);
    const fitted = Math.floor((this.term.options.fontSize ?? this.settings.fontSize) * scale);
    const tiled = this.closest(".pane:not(.spotlight)") && !window.matchMedia?.("(max-width: 600px)").matches;
    const size = Math.max(tiled ? 6 : 11, Math.min(this.settings.fontSize, fitted));
    if (size !== this.term.options.fontSize) this.term.options.fontSize = size;
    this.fitAddon.fit();
    this.updateGeometry();
  }

  private refreshColors(): void {
    const automatic = this.settings.followInterface ? interfaceBackground() : undefined;
    const page = automatic ?? this.settings.pageBg;
    const term = automatic ?? this.settings.termBg;
    applyColors(this, page, term);
    this.q<HTMLInputElement>("setPageBg").value = page;
    this.q<HTMLInputElement>("setTermBg").value = term;
    if (this.term) this.term.options.theme = terminalColors(term);
  }

  private createTerminal(): void {
    const Terminal = this.xterm?.Terminal ?? window.Terminal;
    const FitAddon = this.xterm?.FitAddon ?? window.FitAddon?.FitAddon;
    if (Terminal === undefined) {
      throw new Error("xterm.js (Terminal) not loaded — include @xterm/xterm before terminal.js");
    }
    if (FitAddon === undefined) {
      throw new Error("xterm addon-fit (FitAddon) not loaded — include @xterm/addon-fit before terminal.js");
    }

    applyThemeClasses(this, this.settings.theme, this.settings);
    this.refreshColors();

    this.term = new Terminal({
      theme: terminalColors(this.settings.followInterface ? interfaceBackground() : this.settings.termBg),
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
      fontSize: this.settings.fontSize,
      fontWeight: "normal",
      letterSpacing: 0,
      lineHeight: 1.2,
      allowTransparency: true,
      // Without this xterm follows any URI an OSC 8 sequence names, `javascript:`
      // included, so the far end of the terminal chooses what the page runs.
      linkHandler: safeLinkHandler(),
    });

    const terminalDiv = this.q<HTMLElement>("terminalDiv");
    this.term.open(terminalDiv);
    this.removeTerminalAccess = installTerminalAccess(terminalDiv, this.term);
    this.fitAddon = new FitAddon();
    this.term.loadAddon(this.fitAddon);
    this.sizing.apply(terminalDiv, this.term, this.settings.fontSize);
    requestAnimationFrame(() => this.fitWithMinCols(this.settings.cols));

    this.resizeObserver?.disconnect();
    this.resizeObserver = new ResizeObserver(() => this.fitWithMinCols(this.settings.cols));
    this.resizeObserver.observe(terminalDiv);

    if (!this.closest(".pane")) this.term.focus();
    this.term.onScroll?.(() => this.dispatchEvent(new Event("viewport-change")));
    this.term.onData((data) => this.handleTerminalInput(data));

    // Flush any WS frames that arrived while xterm was not yet ready. Do not
    // re-show the loading overlay if we already painted (or buffered) data.
    if (this._pendingWrites.length > 0 || this._firstDataWritten) {
      const pending = this._pendingWrites;
      this._pendingWrites = [];
      for (const chunk of pending) {
        this.term.write(chunk);
      }
      if (pending.length > 0 || this._firstDataWritten) {
        this._firstDataWritten = true;
        const loading = this.q<HTMLElement>("loadingScreen");
        loading.style.display = "none";
      }
    } else {
      this._firstDataWritten = false;
      const loading = this.q<HTMLElement>("loadingScreen");
      loading.style.removeProperty("display");
    }

    this.updateStatus(this.connected);
  }

  public updateStatus(connected: boolean): void {
    const statusText = connected ? "Connected" : (this.refusal ?? "Disconnected");
    this.querySelectorAll<HTMLElement>("[data-status-dot='1']").forEach((dot) => {
      dot.className = `status-dot${connected ? " connected" : ""}`;
      dot.setAttribute("aria-label", statusText);
    });
    this.querySelectorAll<HTMLElement>("[data-led-indicator='1']").forEach((led) => {
      led.classList.toggle("on", connected);
    });
    this.querySelectorAll<HTMLElement>("[data-status-text='1']").forEach((text) => {
      text.textContent = statusText;
    });
    this.updateGeometry();
  }

  private updateGeometry(): void {
    this.querySelectorAll<HTMLElement>("[data-connection-info='1']").forEach((info) => {
      info.textContent = `${this.term?.cols ?? this.settings.cols}×${this.term?.rows ?? this.settings.rows}`;
    });
  }

  private handleTerminalInput(data: string): void {
    if (!data || !this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    if (this.demo) editDemo(this, data);
    else this.sendData(data);
  }

  private sendData(data: string): void {
    if (this.ws?.readyState !== WebSocket.OPEN) return;
    // Encode as a control-channel data frame (type=input). Plain text without
    // DLE is wire-identical to encodeDataFrame, but framing keeps mixed
    // streams correct when keys contain DLE.
    this.ws.send(encodeWsFrame({ type: "input", data }));
    this.dispatchEvent(new CustomEvent("uterm-data", { detail: data }));
  }

  private resolveWsUrl(): string {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    if (this.config.wsUrl) {
      return this.config.wsUrl.startsWith("/") ? `${proto}//${location.host}${this.config.wsUrl}` : this.config.wsUrl;
    }
    return `${proto}//${location.host}/ws/terminal`;
  }

  private scheduleAck(): void {
    if (this._ackTimer !== null) return;
    this._ackTimer = window.setTimeout(() => {
      this._ackTimer = null;
      this.sendAck();
    }, ACK_THROTTLE_MS);
  }

  private sendAck(): void {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(encodeWsFrame({ type: "ack", bytes: this._ackBytes }));
    }
  }

  private clearAckTimer(): void {
    if (this._ackTimer !== null) {
      window.clearTimeout(this._ackTimer);
      this._ackTimer = null;
    }
  }

  private scheduleReconnect(): void {
    if (this.reconnectTimer !== null) return;
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null;
      if (this.reconnectEnabled && this.ws === null) {
        this.connectWebSocket();
      }
    }, 1000);
  }

  private connectWebSocket(): void {
    this.epoch++;
    this.reconnectEnabled = true;
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws) {
      // Detach before closing, so the old socket's close handler is stale.
      const old = this.ws;
      this.ws = null;
      old.close();
      this.connected = false;
      this.events.dropped();
    }
    const ws = new WebSocket(this.resolveWsUrl());
    this.ws = ws;
    let wasOpen = false;
    this.wsDecoder.reset();
    this._ackBytes = 0;
    this.clearAckTimer();
    ws.onopen = () => {
      if (this.ws !== ws) return;
      wasOpen = true;
      this.refusal = null;
      this.connected = true;
      this.updateStatus(true);
      this.events.opened();
      // The server requests a fresh screen for joining browsers.
    };
    ws.onmessage = (event) => {
      const payload = typeof event.data === "string" ? event.data : "";
      if (!payload) return;
      this._ackBytes += utf8ByteLength(payload);
      this.scheduleAck();
      let frames: ReturnType<ControlChannelDecoder["feed"]>;
      try {
        frames = this.wsDecoder.feed(payload);
      } catch {
        this.wsDecoder.reset();
        this.writeData(payload);
        return;
      }
      for (const frame of frames) {
        // Data chunks are the common path for live term fan-out (server encodes
        // type=term as terminal data). Control frames carry hello/hijack_state
        // and also snapshot (and any type=term still sent as control JSON).
        if (frame.type === "data") {
          this.demo = false;
          this.writeData(frame.data);
          continue;
        }
        const msg = frame.control;
        const mtype = typeof msg.type === "string" ? msg.type : "";
        if (mtype === "term") {
          this.demo = false;
          const data = typeof msg.data === "string" ? msg.data : "";
          if (data) this.writeData(data);
        } else if (mtype === "snapshot") {
          const screen = typeof msg.screen === "string" ? msg.screen : "";
          this.demo = isDemo(msg.prompt_detected, screen);
          // Soft reset + home, then paint screen (same as session-element),
          // then put the cursor where the live stream resumes from.
          this.writeData(SNAPSHOT_PREAMBLE);
          this.writeData(snapshotRows(screen));
          const restore = snapshotCursorRestore(screen, msg.cursor);
          if (restore) this.writeData(restore);
        } else if (["presence_sync", "presence_update", "presence_leave", "control_transfer"].includes(mtype)) {
          this.config.onPresenceMessage?.(msg);
        }
      }
    };
    ws.onclose = (event?: CloseEvent) => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.connected = false;
      this.updateStatus(false);
      const info = closeInfo(event);
      const epoch = this.epoch;
      whenClosed(ws.url, info, wasOpen, (status) => {
        // Disconnected, removed or reconnected while the server was asked.
        if (this.epoch !== epoch) return;
        // Before any reconnect is scheduled: a listener (or a final close code) may stop it.
        if (this.events.closed(info, status, this.reconnectEnabled)) this.scheduleReconnect();
        else if (this.events.refusal) {
          this.refusal = this.events.refusal;
          this.updateStatus(false);
        }
      });
    };
    ws.onerror = () => ws.close();
  }

  // --- Public API ---

  public connect(): void {
    this.connectWebSocket();
  }

  public disconnect(): void {
    this.epoch++;
    this.reconnectEnabled = false;
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    // Detach first: a close this side asked for is not a drop to recover from.
    const ws = this.ws;
    this.ws = null;
    ws?.close();
    this.clearAckTimer();
    if (this.connected) {
      this.connected = false;
      this.updateStatus(false);
    }
    this.events.dropped();
  }

  public writeData(data: string): void {
    if (!this._firstDataWritten) {
      const loading = this.querySelector(`#loadingScreen-${this.uid}`) as HTMLElement | null;
      if (loading) loading.style.display = "none";
      this._firstDataWritten = true;
    }
    if (this.term === null) {
      // connect() may open the WS before firstUpdated builds xterm; buffer.
      this._pendingWrites.push(data);
      return;
    }
    this.term.write(data);
  }

  public viewport() {
    const active = this.term?.buffer.active;
    const rows = this.term?.rows;
    if (!active || !rows) return null;
    const top = active.viewportY ?? active.baseY;
    return { top, rows, total: active.baseY + rows };
  }

  public publishDesktopPin(pin: { desktop: string; x: number; y: number } | null) {
    if (this.ws?.readyState === WebSocket.OPEN) this.ws.send(encodeWsFrame({ type: "presence_update", pin }));
  }

  public publishViewport(visible: boolean) {
    const v = this.viewport();
    if (!v || this.ws?.readyState !== WebSocket.OPEN) return;
    const range = visible ? [v.top / v.total, (v.top + v.rows) / v.total] : [0, 0];
    this.ws.send(
      encodeWsFrame({
        type: "presence_update",
        scroll_line: range[0],
        scroll_range: range,
        total_lines: visible ? v.total : 0,
      }),
    );
  }

  public moveViewport(line: number) {
    this.term?.scrollToLine?.(line);
  }

  public viewportText(): string {
    if (!this.term) return "";
    const active = this.term.buffer.active;
    const start = active.viewportY ?? active.baseY;
    return Array.from(
      { length: this.term.rows ?? 0 },
      (_, i) => active.getLine(start + i)?.translateToString(true) ?? "",
    ).join("\n");
  }

  public getBufferText(maxLines = 200): string {
    if (!this.term) return "";
    const active = this.term.buffer.active;
    const end = active.baseY + active.cursorY;
    const start = Math.max(0, end - Math.max(1, maxLines) + 1);
    const lines: string[] = [];
    for (let i = start; i <= end; i += 1) {
      const line = active.getLine(i)?.translateToString(true) ?? "";
      if (line.trim()) lines.push(line);
    }
    return lines.join("\n");
  }

  public focusTerminal(): void {
    this.term?.focus();
  }

  public dispose(): void {
    this.stopTheme?.();
    this.stopTheme = undefined;
    this.removeTerminalAccess?.();
    this.removeTerminalAccess = undefined;
    this.disconnect();
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.sizing.detach();
    this.term?.dispose();
    this.term = null;
    this.fitAddon = null;
    this.remove();
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "uterm-terminal": TerminalElement;
  }
}

export function registerTerminalElement(registry: CustomElementRegistry = customElements): void {
  if (!registry.get("uterm-terminal")) {
    registry.define("uterm-terminal", TerminalElement);
  }
}
