//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { TerminalElement } from "./terminal-element.js";

type Range = [number, number];
export function readRange(value: unknown): Range | null {
  if (!Array.isArray(value) || value.length !== 2) return null;
  const [a, b] = value;
  return typeof a === "number" && typeof b === "number" && a >= 0 && a < b && b <= 1 ? [a, b] : null;
}

// Align the top row when the histories match. With different wrapping or
// scrollback sizes the fraction is approximate. Keep a tailing viewer live.
export function destination([top, bottom]: Range, rows: number, total: number) {
  return bottom === 1 ? total - rows : Math.min(total - rows, Math.round(top * total));
}

function action(label: string, run: () => void) {
  const button = document.createElement("button");
  button.textContent = label;
  button.onclick = run;
  return button;
}

export class SharedLocation {
  private bar = document.createElement("div");
  private people = new Map<string, { name: string; range: Range | null }>();
  private mine = "";
  private sharing = false;
  private following = false;
  private timer: number | undefined;
  private peer = document.createElement("select");
  private position = document.createElement("span");
  private share = action("Share view", () => this.broadcast(!this.sharing));
  private jump = action("Jump", () => {
    this.release();
    this.seek();
  });
  private follow = action("Follow", () => {
    if (this.following) {
      this.release();
      return;
    }
    if (this.sharing) this.broadcast(false);
    this.following = true;
    this.seek();
    this.render();
  });
  constructor(
    private terminal: TerminalElement,
    pane: HTMLElement,
  ) {
    this.bar.hidden = true;
    this.bar.className = "shared-location";
    this.share.title = "Send your scroll position to participants in this terminal";
    this.peer.setAttribute("aria-label", "Shared view");
    this.peer.onchange = () => {
      this.release();
      this.render();
    };
    this.follow.title = "Track their view until you scroll away";
    this.jump.title = "Go to their position once";
    this.bar.append(this.share, this.position, this.peer, this.jump, this.follow);
    pane.append(this.bar);
    terminal.addEventListener("viewport-change", () => {
      this.describe();
      if (this.sharing && this.timer === undefined) {
        this.timer = window.setTimeout(() => {
          this.timer = undefined;
          if (this.sharing) this.terminal.publishViewport(true);
        }, 100);
      }
    });
    for (const name of ["wheel", "pointerdown", "touchstart", "keydown"]) {
      terminal.addEventListener(name, () => this.release(), { capture: true, passive: true });
    }
  }
  private release() {
    this.following = false;
    this.follow.textContent = "Follow";
    this.follow.setAttribute("aria-pressed", "false");
  }
  private broadcast(on: boolean) {
    this.release();
    this.sharing = on;
    this.terminal.publishViewport(on);
    this.render();
  }
  private describe() {
    const view = this.terminal.viewport?.();
    if (view)
      this.position.textContent =
        view.top + view.rows === view.total ? "Live" : `Rows ${view.top + 1}–${view.top + view.rows}`;
  }
  private seek() {
    const range = this.people.get(this.peer.value)?.range;
    const view = this.terminal.viewport?.();
    if (view && range) this.terminal.moveViewport(destination(range, view.rows, view.total));
  }
  reset() {
    window.clearTimeout(this.timer);
    this.timer = undefined;
    this.mine = "";
    this.people.clear();
    this.sharing = false;
    this.release();
    this.bar.hidden = true;
    this.peer.replaceChildren();
  }
  private update(value: unknown) {
    if (!value || typeof value !== "object") return;
    const row = value as Record<string, unknown>;
    const id = row.user_id;
    if (typeof id !== "string" || !id) return;
    const previous = this.people.get(id);
    const name = typeof row.name === "string" ? row.name.trim().slice(0, 48) : previous?.name;
    if (!name) return;
    const range = "scroll_range" in row ? readRange(row.scroll_range) : (previous?.range ?? null);
    this.people.set(id, { name, range });
  }
  receive(msg: Record<string, unknown>) {
    if (msg.type === "presence_sync") {
      if (typeof msg.your_id === "string") this.mine = msg.your_id;
      this.people.clear();
      if (Array.isArray(msg.users)) for (const item of msg.users) this.update(item);
    } else if (msg.type === "presence_update") this.update(msg);
    else if (msg.type === "presence_leave" && typeof msg.user_id === "string") this.people.delete(msg.user_id);
    else return;
    this.render();
    if (this.following && (msg.type === "presence_sync" || msg.user_id === this.peer.value)) this.seek();
  }
  private render() {
    this.bar.hidden = !this.mine;
    this.describe();
    const selected = this.peer.value;
    const options = [];
    for (const [id, { name, range }] of this.people) {
      if (id === this.mine || !range) continue;
      const location = range[1] === 1 ? "live" : `${Math.round(range[0] * 100)}%`;
      options.push(new Option(`${name} · ${location}`, id));
    }
    this.peer.replaceChildren(...options);
    if (options.some((option) => option.value === selected)) this.peer.value = selected;
    else this.release();
    this.jump.hidden = this.peer.hidden = this.follow.hidden = !options.length;
    this.share.textContent = this.sharing ? "Stop sharing" : "Share view";
    this.share.setAttribute("aria-pressed", String(this.sharing));
    this.follow.textContent = this.following ? "Unfollow" : "Follow";
    this.follow.setAttribute("aria-pressed", String(this.following));
  }
}
