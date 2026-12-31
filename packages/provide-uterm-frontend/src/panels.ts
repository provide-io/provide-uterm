//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
/**
 * Recursive VNC + terminal tiling page ("nautilus" panels).
 *
 * Starts as a VNC | terminal split screen; every pane can split again and the
 * whole layout can spiral (golden-ratio nautilus). Pure layout math lives in
 * panels-model.ts; this module owns the DOM and the live connections.
 *
 * URL params:
 *   vnc  = comma list of `workerId~hijackId~targetId` triples (VNC pane pool)
 *   term = comma list of `workerId~role` pairs (terminal pane pool; role=browser)
 *   fill=terminal also fills empty VNC slots when only terminal sources exist.
 *   arrange=grid opens three or four terminal-only fill sources together.
 *   Panes round-robin through each pool, so one entry = shared, many = fan-out.
 */

import { sessionLabel } from "./session-label.js";
import { mountCommands } from "./commands.js";
import { UTERM_CLOSE_EVENT, UTERM_CONNECTION_EVENT } from "./connection-events.js";
import { DesktopPointers } from "./desktop-pointers.js";
import { Director } from "./panel-director.js";
import { type Binding, parseLayout, serializeLayout } from "./panel-layout.js";
import { PanelPresence } from "./panel-presence.js";
import {
  closeLeaf,
  collectLeaves,
  type IdGen,
  initialLayout,
  type Leaf,
  makeIdGen,
  type Node,
  nautilusAdd,
  splitLeaf,
  unit,
} from "./panels-model.js";
import { SharedLocation } from "./shared-location.js";
import { registerTerminalElement } from "./terminal-element.js";
import { attachVnc, type VncAttachHandle, type VncStatusState } from "./vnc-page.js";

registerTerminalElement();

interface VncSource {
  workerId: string;
  hijackId: string;
  targetId: string;
}
interface TermSource {
  workerId: string;
  role: string;
}

interface MountedPane {
  el: HTMLElement;
  dispose: () => void;
}

function readPools(search: string): { vnc: VncSource[]; term: TermSource[] } {
  const q = new URLSearchParams(search);
  const vnc = (q.get("vnc") ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((triple) => {
      const [workerId, hijackId, targetId] = triple.split("~");
      return { workerId, hijackId, targetId } as VncSource;
    })
    .filter((v) => v.workerId && v.hijackId && v.targetId);
  const term = (q.get("term") ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((pair) => {
      const [workerId, role] = pair.split("~");
      return { workerId, role: role || "browser" } as TermSource;
    })
    .filter((t) => t.workerId);
  return { vnc, term };
}

export class PanelsPage {
  private layout: Node;
  private readonly mkId: IdGen = makeIdGen("p");
  private nautilusStep = 0;
  private readonly panes = new Map<string, MountedPane>();
  private readonly stage: HTMLElement;
  private readonly countEl: HTMLElement | null;
  private paneNumber = 0;
  // The input pools repeat. Keep each source's ordinal even when all its views close.
  private readonly sources = new Map<string, number>();
  private vncCursor = 0;
  private termCursor = 0;
  private readonly vncPool: VncSource[];
  private readonly termPool: TermSource[];
  private readonly terminalFill: boolean;

  constructor(stage: HTMLElement, search: string = window.location.search) {
    this.stage = stage;
    this.countEl = document.getElementById("panels-count");
    const pools = readPools(search);
    this.vncPool = pools.vnc;
    this.termPool = pools.term;
    this.terminalFill =
      !pools.vnc.length && pools.term.length > 0 && new URLSearchParams(search).get("fill") === "terminal";
    const count = this.termPool.length;
    // Preserve the two-pane default for existing multi-source links.
    if (this.terminalFill && (count === 3 || count === 4) && new URLSearchParams(search).get("arrange") === "grid") {
      this.layout = {
        kind: "split",
        id: this.mkId(),
        dir: "col",
        ratio: 0.5,
        first: unit(this.mkId),
        second: count === 4 ? unit(this.mkId) : { kind: "leaf", id: this.mkId(), pane: "terminal" },
      };
    } else {
      this.layout = initialLayout(this.mkId);
    }
    this.render();
    (window as unknown as { utermPanels?: PanelsPage }).utermPanels = this;
  }

  get sourceCounts() {
    return { terminal: this.termPool.length, vnc: this.vncPool.length };
  }

  get leafCount(): number {
    return collectLeaves(this.layout).length;
  }

  splitPane(leafId: string): void {
    this.layout = splitLeaf(this.layout, leafId, this.mkId);
    this.render();
  }

  closePane(leafId: string): void {
    const next = closeLeaf(this.layout, leafId);
    if (next === null) return; // never remove the last pane
    this.layout = next;
    this.render();
  }

  nautilus(): void {
    this.layout = nautilusAdd(this.layout, this.mkId, this.nautilusStep++);
    this.render();
  }

  private bindings = new Map<string, Binding>();

  normalizeLayout(text: string): string {
    const { root, bindings } = this.decode(text, makeIdGen());
    return serializeLayout(root, (id) => bindings.get(id) as Binding);
  }

  exportLayout(): string {
    const text = serializeLayout(this.layout, (id) => {
      const el = this.panes.get(id)?.el;
      if (!el) throw new Error("Missing pane");
      return {
        pane: el.classList.contains("pane-vnc") ? "vnc" : "terminal",
        slot: Number(el.dataset.slot),
        label: el.dataset.label ?? "",
      };
    });
    this.decode(text, makeIdGen());
    return text;
  }

  private decode(text: string, next: IdGen) {
    return parseLayout(text, next, { terminal: this.termPool.length, vnc: this.vncPool.length });
  }

  restoreLayout(text: string): void {
    const { root, bindings } = this.decode(text, this.mkId);
    this.layout = root;
    this.bindings = bindings;
    this.termCursor = this.vncCursor = this.nautilusStep = 0;
    this.render();
  }

  private nextVnc(): VncSource | null {
    if (this.vncPool.length === 0) return null;
    const s = this.vncPool[this.vncCursor % this.vncPool.length] ?? null;
    this.vncCursor++;
    return s;
  }

  private nextTerm(): TermSource | null {
    if (this.termPool.length === 0) return null;
    const s = this.termPool[this.termCursor % this.termPool.length] ?? null;
    this.termCursor++;
    return s;
  }

  private readonly pointers = new Map<string, DesktopPointers>();

  private pointersFor(worker: string) {
    let group = this.pointers.get(worker);
    if (!group) {
      group = new DesktopPointers();
      this.pointers.set(worker, group);
    }
    return group;
  }

  private mountVnc(leaf: Leaf): MountedPane {
    const el = document.createElement("div");
    el.className = "pane pane-vnc";
    el.dataset.leaf = leaf.id;
    const binding = this.bindings.get(leaf.id);
    el.dataset.slot = String(binding?.slot ?? (this.vncCursor % (this.vncPool.length || 1)) + 1);
    el.dataset.label = binding?.label ?? "";
    const src = binding ? (this.vncPool[binding.slot - 1] ?? null) : this.nextVnc();
    const { bar, status } = this.paneBar(el, leaf, "VNC", src);
    const screen = document.createElement("div");
    screen.className = "pane-screen";
    el.append(bar, screen);
    let handle: VncAttachHandle | null = null;
    let detach: (() => void) | undefined;
    if (src) {
      handle = attachVnc(
        screen,
        { workerId: src.workerId, hijackId: src.hijackId, targetId: src.targetId, viewOnly: false, token: null },
        // Connection errors may contain the whole URL, including the lease.
        {
          onStatus: (state) => {
            status(state);
            detach?.();
            // Independent VNC leases can share one presence-enabled terminal.
            // With multiple terminals only a matching worker is unambiguous.
            const channel = this.termPool.length === 1 ? this.termPool[0]?.workerId : src.workerId;
            detach =
              state === "connected" && channel
                ? this.pointersFor(channel).attach(screen, bar, src.targetId, channel)
                : undefined;
          },
        },
      );
    }
    return {
      el,
      dispose: () => {
        detach?.();
        handle?.disconnect();
      },
    };
  }

  private mountTerminal(leaf: Leaf): MountedPane {
    const el = document.createElement("div");
    el.className = "pane pane-term";
    el.dataset.leaf = leaf.id;
    const binding = this.bindings.get(leaf.id);
    el.dataset.slot = String(binding?.slot ?? (this.termCursor % (this.termPool.length || 1)) + 1);
    el.dataset.label = binding?.label ?? "";
    const src = binding ? (this.termPool[binding.slot - 1] ?? null) : this.nextTerm();
    const { bar, status } = this.paneBar(el, leaf, "TERM", src);
    const host = document.createElement("div");
    host.className = "pane-screen";
    el.append(bar, host);
    if (src) {
      // uterm-terminal's own ResizeObserver shrinks the font (min 6px) to keep
      // ~80 columns fitting, so as the nautilus panes get smaller the text
      // scales down and the whole transcript stays visible — no CSS transform
      // (which breaks xterm's canvas measurement).
      const w = document.createElement("uterm-terminal");
      const preferences = document.createElement("button");
      preferences.className = "pane-preferences";
      preferences.dataset.testid = "pane-settings";
      preferences.setAttribute("aria-expanded", "false");
      preferences.textContent = "⚙";
      preferences.title = `Terminal settings for ${sessionLabel(src.workerId)}`;
      preferences.setAttribute("aria-label", preferences.title);
      preferences.onclick = () => w.querySelector<HTMLButtonElement>(".gear-btn")?.click();
      bar.insertBefore(preferences, bar.querySelector(".pane-btn"));
      const location = new SharedLocation(w, el);
      const people = new PanelPresence(bar, host, location);
      const pointers = this.pointersFor(src.workerId);
      w.config = {
        wsUrl: `/ws/${src.role}/${src.workerId}/term`,
        title: sessionLabel(src.workerId),
        onPresenceMessage: (msg) => {
          pointers.receive(w, msg);
          location.receive(msg);
          people.receive(msg);
        },
      };
      w.addEventListener(UTERM_CONNECTION_EVENT, ({ detail }) => {
        if (!detail.connected) {
          pointers.disconnect(w);
          people.reset();
          location.reset();
        }
        status(detail.connected ? "connected" : "disconnected");
      });
      w.addEventListener(UTERM_CLOSE_EVENT, ({ detail }) => {
        pointers.disconnect(w);
        people.reset();
        location.reset();
        status(detail.willReconnect ? "connecting" : "disconnected");
      });
      host.appendChild(w);
      const timer = window.setTimeout(() => w.connect(), 0);
      return {
        el,
        dispose: () => {
          pointers.disconnect(w);
          location.reset();
          window.clearTimeout(timer);
        },
      };
    }
    return { el, dispose: () => {} };
  }

  private paneBar(el: HTMLElement, leaf: Leaf, kind: "VNC" | "TERM", src: VncSource | TermSource | null) {
    const bar = document.createElement("div");
    bar.className = "pane-bar";
    const number = ++this.paneNumber;
    el.dataset.testid = `workspace-pane-${number}`;
    el.tabIndex = -1;
    bar.dataset.testid = "pane-controls";
    const view = document.createElement("span");
    view.className = "pane-number";
    view.textContent = `#${number}`;
    const label = document.createElement("span");
    label.className = "pane-kind";
    label.textContent = kind;
    bar.append(view, label);
    if (src) {
      // A VNC source is a target on a worker. A terminal is the worker itself.
      // Changing credentials or viewing role does not change the underlying screen.
      const target = "targetId" in src ? src.targetId : null;
      const key = JSON.stringify([src.workerId, target]);
      const ordinal = this.sources.get(key) ?? this.sources.size + 1;
      this.sources.set(key, ordinal);
      const code = kind[0] + String(ordinal);
      const labelName = sessionLabel(src.workerId);
      const name = target ? `${target} · ${labelName}` : labelName;
      const chip = document.createElement("span");
      chip.className = "pane-code";
      chip.textContent = code;
      const title = document.createElement("bdi");
      title.className = "pane-name";
      title.textContent = name;
      bar.append(chip, title);
      // Space adjacent sources around the hue circle. The code also works in grayscale.
      el.style.setProperty("--source-hue", String((164 + (ordinal - 1) * 137) % 360));
      bar.title = `Pane ${number} · ${kind} ${code} · ${name}`;
    } else {
      bar.title = `Pane ${number} · ${kind}`;
    }
    el.setAttribute("role", "group");
    el.setAttribute("aria-label", bar.title);
    const badge = document.createElement("span");
    badge.className = "pane-badge";
    badge.dataset.testid = "pane-connection";
    badge.id = `connection-${leaf.id}`;
    el.setAttribute("aria-describedby", badge.id);
    const status = (state: VncStatusState) => {
      el.dataset.state = state;
      badge.textContent = state.charAt(0).toUpperCase() + state.slice(1);
      badge.title = badge.textContent;
    };
    if (!src) badge.textContent = `no ${kind.toLowerCase()} source`;
    const splitBtn = document.createElement("button");
    splitBtn.className = "pane-btn";
    splitBtn.dataset.testid = "pane-split";
    splitBtn.title = "Split this pane";
    splitBtn.textContent = "⊞";
    splitBtn.addEventListener("click", () => this.splitPane(leaf.id));
    const closeBtn = document.createElement("button");
    closeBtn.className = "pane-btn pane-close";
    closeBtn.dataset.testid = "pane-close";
    closeBtn.title = "Close this pane";
    closeBtn.textContent = "×";
    closeBtn.addEventListener("click", () => this.closePane(leaf.id));
    splitBtn.setAttribute("aria-label", `Split pane ${number}`);
    closeBtn.setAttribute("aria-label", `Close pane ${number}`);
    bar.append(badge, splitBtn, closeBtn);
    return { bar, status };
  }

  private paneFor(leaf: Leaf): HTMLElement {
    let mounted = this.panes.get(leaf.id);
    if (!mounted) {
      // A terminal leaf with no terminal source but a VNC pool available renders
      // as a VNC-of-terminal (noVNC scale-viewport shrinks the desktop, so its
      // font shrinks with the pane) — used when every pane should show the same
      // live terminal through the relay.
      const asVnc =
        !this.terminalFill && (leaf.pane === "vnc" || (this.termPool.length === 0 && this.vncPool.length > 0));
      mounted = asVnc ? this.mountVnc(leaf) : this.mountTerminal(leaf);
      this.panes.set(leaf.id, mounted);
    }
    if (!mounted.el.querySelector(".pane-name, .empty-source")) {
      const message = document.createElement("div");
      message.className = "empty-source";
      const kind = mounted.el.classList.contains("pane-vnc") ? "a desktop" : "a terminal";
      message.textContent = `Open a Panels link that includes ${kind} to use this pane.`;
      if (this.termPool.length || this.vncPool.length) {
        const choose = document.createElement("button");
        choose.type = "button";
        choose.textContent = "Choose another layout";
        choose.onclick = () => document.getElementById("layouts")?.click();
        message.append(choose);
      }
      mounted.el.querySelector(".pane-screen")?.append(message);
    }
    return mounted.el;
  }

  private buildNode(node: Node): HTMLElement {
    if (node.kind === "leaf") {
      return this.paneFor(node);
    }
    const box = document.createElement("div");
    box.className = `split split-${node.dir}`;
    const a = document.createElement("div");
    a.className = "split-cell";
    a.style.flex = `${node.ratio}`;
    a.appendChild(this.buildNode(node.first));
    const b = document.createElement("div");
    b.className = "split-cell";
    b.style.flex = `${1 - node.ratio}`;
    b.appendChild(this.buildNode(node.second));
    box.append(a, b);
    return box;
  }

  private render(): void {
    const active = document.activeElement;
    const focused = active instanceof HTMLElement && this.stage.contains(active) ? active : null;
    const index = Array.from(this.stage.querySelectorAll(".pane")).findIndex((pane) => pane.contains(focused));
    this.stage.dispatchEvent(new Event("panels-reset"));
    // Dispose panes whose leaves no longer exist (moved-out DOM keeps live ones).
    const live = new Set(collectLeaves(this.layout).map((l) => l.id));
    for (const [id, pane] of this.panes) {
      if (!live.has(id)) {
        pane.dispose();
        this.panes.delete(id);
      }
    }
    for (const [id] of this.bindings) {
      if (!live.has(id)) this.bindings.delete(id);
    }
    const tree = this.buildNode(this.layout);
    this.stage.replaceChildren(tree);
    for (const { el } of this.panes.values()) {
      const close = el.querySelector<HTMLButtonElement>(".pane-close");
      if (close) close.disabled = this.panes.size === 1;
    }
    this.stage.dispatchEvent(new Event("panels-ready"));
    if (this.countEl) this.countEl.textContent = String(this.leafCount);
    // Reparenting the split tree clears focus even when its original control survives.
    if (index >= 0 && focused) {
      const panes = this.stage.querySelectorAll<HTMLElement>(".pane");
      if (focused.isConnected && !focused.matches(":disabled") && !focused.closest("[hidden],[inert]")) focused.focus();
      else panes[Math.min(index, panes.length - 1)]?.focus();
    }
  }
}

function boot(): void {
  if (typeof document === "undefined") return;
  const stage = document.getElementById("panels-stage");
  if (!stage) return;
  const page = new PanelsPage(stage);
  const controls = document.getElementById("director");
  if (controls) new Director(stage, controls, page);
  mountCommands(document.querySelector(".panels-topbar"));
  document.getElementById("panels-nautilus")?.addEventListener("click", () => page.nautilus());
}

boot();
