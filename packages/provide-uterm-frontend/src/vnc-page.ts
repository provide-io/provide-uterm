//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
/**
 * First-party VNC console page: noVNC RFB client over uterm binary WS relay.
 *
 * Query params:
 *   worker_id, hijack_id, target_id (required for connect)
 *   view_only=1 (optional)
 *   token / access_token — optional Bearer for environments that put JWT in query
 *
 * The RFB client is loaded dynamically so unit tests of pure helpers do not
 * pull in noVNC's CJS graph under vitest.
 */

import { mountCommands } from "./commands.js";
import {
  buildVncWsUrl,
  readVncPageParams,
  statusFromCloseCode,
  type VncPageParams,
  type VncStatusState,
} from "./vnc-url.js";

export {
  buildVncWsUrl,
  readVncPageParams,
  sanitizeId,
  statusFromCloseCode,
  type VncPageParams,
  type VncStatusInfo,
  type VncStatusState,
} from "./vnc-url.js";

/** Import path of the real RFB client (asserted by structural tests). */
export const NOVNC_RFB_MODULE = "@novnc/novnc";

type RfbInstance = {
  viewOnly: boolean;
  scaleViewport: boolean;
  clipViewport: boolean;
  resizeSession: boolean;
  background: string;
  addEventListener: (type: string, listener: (ev: Event) => void) => void;
  removeEventListener: (type: string, listener: (ev: Event) => void) => void;
  disconnect: () => void;
};

export type RfbConstructor = new (
  target: HTMLElement,
  urlOrChannel: string | WebSocket,
  options?: Record<string, unknown>,
) => RfbInstance;

/** Expose the canvas and provide a keyboard route back to local controls. */
export function labelDesktop(host: HTMLElement, name: string) {
  const canvas = host.querySelector("canvas");
  if (!canvas) return;
  canvas.dataset.testid = "vnc-desktop";
  canvas.setAttribute("aria-label", `Remote desktop · ${name}`);
  canvas.setAttribute("aria-description", "Control Shift F6 returns to page controls.");
  canvas.setAttribute("aria-keyshortcuts", "Control+Shift+F6");
  canvas.addEventListener("keydown", event => {
    if (!event.ctrlKey || !event.shiftKey || event.key !== "F6") return;
    const target = host.closest(".pane")?.querySelector<HTMLElement>(".pane-bar button") ??
      document.querySelector<HTMLElement>(".ut-commands");
    if (target) {
      event.preventDefault();
      event.stopImmediatePropagation();
      target.focus();
    }
  }, true);
}

function configureRfb(inst: RfbInstance, viewOnly: boolean): void {
  inst.viewOnly = viewOnly;
  // Fit desktop into the host; noVNC owns canvas CSS size (do not CSS-stretch
  // the canvas — that double-scales and destroys terminal text).
  inst.scaleViewport = true;
  inst.clipViewport = false;
  inst.resizeSession = false;
  // Match .vnc-screen so any residual letterbox blends into the panel.
  inst.background = "#071310";
  // Prefer quality over compression thrash for readable terminal glyphs.
  try {
    (inst as { qualityLevel?: number }).qualityLevel = 9;
    (inst as { compressionLevel?: number }).compressionLevel = 2;
  } catch {
    // older noVNC stubs in tests may not expose these
  }
}

/** Unwrap CJS/ESM default-export nests until we have a constructor. */
export function resolveRfbConstructor(mod: unknown): RfbConstructor {
  let cur: unknown = mod;
  // Vite/CJS interop can nest: module → { default: RFB } → { default: RFB }.
  for (let i = 0; i < 4; i++) {
    if (typeof cur === "function") {
      return cur as RfbConstructor;
    }
    if (cur && typeof cur === "object" && "default" in (cur as object)) {
      cur = (cur as { default: unknown }).default;
      continue;
    }
    break;
  }
  throw new Error(`noVNC RFB export is not a constructor (got ${typeof cur})`);
}

async function loadRfbClass(): Promise<RfbConstructor> {
  // Real noVNC client — not a local RFB reimplementation.
  // Dynamic import keeps the heavy graph out of unit-test imports of pure
  // helpers (see vnc-url.ts); Vite still bundles this into the page chunk.
  // Package export is ESM core/rfb.js as of @novnc/novnc@1.7.
  const mod = await import("@novnc/novnc");
  return resolveRfbConstructor(mod);
}

export interface VncAttachHandle {
  disconnect(): void;
}

export interface VncAttachOptions {
  RfbClass?: RfbConstructor | null;
  onStatus?: (state: VncStatusState, message: string) => void;
  onDims?: (text: string) => void;
}

/**
 * Attach a live noVNC RFB session into *screenEl* for the given params.
 *
 * A lean, embeddable alternative to {@link VncConsolePage} for hosts that manage
 * their own chrome (e.g. the tiling panels page) — no required element IDs, one
 * RFB per call. Returns a handle whose ``disconnect()`` tears the session down.
 */
export function attachVnc(screenEl: HTMLElement, params: VncPageParams, opts: VncAttachOptions = {}): VncAttachHandle {
  const status = opts.onStatus ?? (() => {});
  const dims = opts.onDims ?? (() => {});
  let rfb: RfbInstance | null = null;
  let disposed = false;

  const refreshDims = (): void => {
    const canvas = screenEl.querySelector("canvas");
    if (canvas instanceof HTMLCanvasElement && canvas.width > 0) {
      dims(`${canvas.width}×${canvas.height}`);
    }
  };

  let url: string;
  try {
    url = buildVncWsUrl(params);
  } catch (err) {
    status("error", String(err));
    return { disconnect: () => {} };
  }

  status("connecting", "Connecting…");
  screenEl.replaceChildren();

  const start = async (): Promise<void> => {
    try {
      const RfbClass = opts.RfbClass ?? (await loadRfbClass());
      if (disposed) return;
      const inst = new RfbClass(screenEl, url, { wsProtocols: [] });
      configureRfb(inst, params.viewOnly);
      labelDesktop(screenEl, params.targetId);
      inst.addEventListener("connect", () => {
        status("connected", `Connected · ${params.targetId}`);
        window.setTimeout(refreshDims, 200);
        window.setTimeout(refreshDims, 1200);
      });
      inst.addEventListener("disconnect", (ev: Event) => {
        const detail = (ev as CustomEvent<{ clean?: boolean; code?: number }>).detail;
        const info = statusFromCloseCode(detail?.code);
        const cleanWithoutCode = detail?.clean === true && detail.code === undefined;
        status(cleanWithoutCode ? "disconnected" : info.state, cleanWithoutCode ? "Disconnected" : info.message);
        rfb = null;
      });
      inst.addEventListener("securityfailure", () => status("error", "RFB security failure"));
      rfb = inst;
    } catch (err) {
      status("error", `Failed to start RFB client: ${String(err)}`);
    }
  };
  void start();

  return {
    disconnect(): void {
      disposed = true;
      if (rfb) {
        try {
          rfb.disconnect();
        } catch {
          // ignore
        }
        rfb = null;
      }
    },
  };
}

export class VncConsolePage {
  private readonly statusEl: HTMLElement;
  private readonly detailEl: HTMLElement;
  private readonly screenEl: HTMLElement;
  private readonly dimsEl: HTMLElement | null;
  private readonly connectBtn: HTMLButtonElement;
  private readonly disconnectBtn: HTMLButtonElement;
  private rfb: RfbInstance | null = null;
  private readonly params: VncPageParams;
  private readonly RfbClass: RfbConstructor | null;
  private connecting = false;

  constructor(
    root: ParentNode = document,
    params: VncPageParams = readVncPageParams(),
    RfbClass: RfbConstructor | null = null,
  ) {
    this.params = params;
    this.RfbClass = RfbClass;
    this.statusEl = requireEl(root, "#vnc-status");
    this.detailEl = requireEl(root, "#vnc-detail");
    this.screenEl = requireEl(root, "#vnc-screen");
    this.dimsEl = root.querySelector<HTMLElement>("#vnc-dims");
    this.connectBtn = requireEl(root, "#vnc-connect") as HTMLButtonElement;
    this.disconnectBtn = requireEl(root, "#vnc-disconnect") as HTMLButtonElement;

    this.connectBtn.addEventListener("click", () => {
      void this.connect();
    });
    this.disconnectBtn.addEventListener("click", () => {
      this.disconnect();
    });

    this.setStatus("idle", "Waiting for a session");
    // Auto-connect when all required ids are present (bookmarkable URL).
    if (params.workerId && params.hijackId && params.targetId) {
      void this.connect();
    }

    // Expose for e2e / Playwright.
    (window as unknown as { utermVnc?: VncConsolePage }).utermVnc = this;
  }

  get statusState(): VncStatusState {
    return (this.statusEl.dataset.state as VncStatusState) || "idle";
  }

  describeParams(): string {
    const p = this.params;
    if (!p.workerId || !p.hijackId || !p.targetId) {
      return "Missing worker_id, hijack_id, or target_id query params.";
    }
    return `target=${p.targetId} worker=${p.workerId} hijack=${p.hijackId.slice(0, 8)}…`;
  }

  setStatus(state: VncStatusState, message: string): void {
    this.connectBtn.textContent = state === "idle" || state === "connecting" ? "Connect" : "Reconnect";
    this.statusEl.dataset.state = state;
    this.statusEl.textContent = message;
    this.detailEl.textContent = `${this.params.viewOnly ? "View only" : "Interactive"} · ${this.params.workerId}`;
  }

  private setDims(text: string): void {
    if (this.dimsEl) {
      this.dimsEl.textContent = text;
    }
  }

  private refreshCanvasDims(): void {
    const canvas = this.screenEl.querySelector("canvas");
    if (canvas instanceof HTMLCanvasElement && canvas.width > 0 && canvas.height > 0) {
      this.setDims(`${canvas.width}×${canvas.height} · ${this.params.targetId || "desktop"}`);
      return;
    }
    this.setDims(this.params.targetId ? `target ${this.params.targetId}` : "—");
  }

  async connect(): Promise<void> {
    if (this.connecting) return;
    if (this.rfb) {
      this.disconnect();
    }
    let url: string;
    try {
      url = buildVncWsUrl(this.params);
    } catch (err) {
      this.setStatus("error", String(err));
      return;
    }

    this.connecting = true;
    this.setStatus("connecting", "Connecting…");
    this.connectBtn.disabled = true;
    this.disconnectBtn.disabled = false;
    this.screenEl.replaceChildren();

    try {
      const RfbClass = this.RfbClass ?? (await loadRfbClass());
      const options: Record<string, unknown> = {
        // Raw binary RFB over our relay (not a websockify subprotocol).
        wsProtocols: [],
      };
      const rfb = new RfbClass(this.screenEl, url, options);
      configureRfb(rfb, this.params.viewOnly);
      labelDesktop(this.screenEl, this.params.targetId);

      rfb.addEventListener("connect", () => {
        this.setStatus("connected", `Connected · ${this.params.targetId}`);
        // Canvas dims land shortly after ServerInit / first paint.
        window.setTimeout(() => this.refreshCanvasDims(), 200);
        window.setTimeout(() => this.refreshCanvasDims(), 1200);
      });
      rfb.addEventListener("disconnect", (ev: Event) => {
        const detail = (ev as CustomEvent<{ clean?: boolean; code?: number }>).detail;
        const code = detail?.code;
        const info = statusFromCloseCode(code);
        if (code === undefined && detail?.clean) {
          this.setStatus("disconnected", "Disconnected");
        } else if (code === undefined) {
          this.setStatus("error", "Connection lost");
        } else {
          this.setStatus(info.state, info.message);
        }
        this.rfb = null;
        this.connectBtn.disabled = false;
        this.disconnectBtn.disabled = true;
        this.setDims("—");
      });
      rfb.addEventListener("securityfailure", () => {
        this.setStatus("error", "RFB security failure");
      });

      this.rfb = rfb;
      this.setDims("negotiating…");
    } catch (err) {
      this.setStatus("error", `Failed to start RFB client: ${String(err)}`);
      this.connectBtn.disabled = false;
      this.disconnectBtn.disabled = true;
    } finally {
      this.connecting = false;
    }
  }

  disconnect(): void {
    if (this.rfb) {
      try {
        this.rfb.disconnect();
      } catch {
        // ignore
      }
      this.rfb = null;
    }
    this.connectBtn.disabled = false;
    this.disconnectBtn.disabled = true;
    this.setStatus("disconnected", "Disconnected");
  }
}

function requireEl<T extends Element>(root: ParentNode, selector: string): T {
  const el = root.querySelector<T>(selector);
  if (el === null) {
    throw new Error(`Missing required element: ${selector}`);
  }
  return el;
}

function boot(): void {
  if (typeof document === "undefined") return;
  if (!document.getElementById("vnc-screen")) return;
  new VncConsolePage();
  mountCommands(document.querySelector("header"));
}

boot();
