//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { participantColor, seat } from "./participant.js";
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
  private people = new Map<string, { name: string; color: string; range: Range | null }>();
  private track = document.createElement("div");
  private markers = new Map<string, HTMLButtonElement>();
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
  private live = action("Return to live", () => {
    this.release();
    const view = this.terminal.viewport?.();
    if (view) this.terminal.moveViewport(view.total - view.rows);
    this.terminal.focusTerminal?.();
  });
  constructor(
    private terminal: TerminalElement,
    pane: HTMLElement,
  ) {
    this.bar.hidden = true;
    this.bar.className = "shared-location";
    this.bar.setAttribute("role", "group");
    this.bar.setAttribute("aria-label", "Shared scroll position");
    this.bar.dataset.testid = "pane-location";
    this.position.dataset.testid = "pane-position";
    this.share.dataset.testid = "share-view";
    this.follow.dataset.testid = "follow-view";
    this.live.dataset.testid = "return-live";
    this.share.title = "Send your scroll position to participants in this terminal";
    this.peer.setAttribute("aria-label", "Shared view");
    this.peer.onchange = () => {
      this.release();
      this.render();
    };
    this.follow.title = "Track their view until you scroll away";
    this.jump.title = "Go to their position once";
    this.share.className = "share";
    this.jump.className = "jump";
    this.follow.className = "follow";
    this.live.className = "return-live";
    this.live.hidden = true;
    this.track.className = "view-track";
    this.track.setAttribute("role", "group");
    this.track.hidden = true;
    this.track.setAttribute("aria-label", "People sharing their scroll position");
    pane.querySelector(".pane-screen")?.append(this.track);
    this.bar.append(this.share, this.position, this.peer, this.jump, this.follow, this.live);
    this.bar.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && !this.live.hidden && event.target !== this.peer) {
        event.preventDefault();
        this.live.click();
      }
    });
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
    const wasFollowing = this.following;
    this.following = false;
    if (wasFollowing) this.describe();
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
    if (!view) return;
    const behind = view.total - view.rows - view.top;
    const peer = this.following ? this.people.get(this.peer.value) : null;
    const position = behind > 0 ? `${behind} line${behind === 1 ? "" : "s"} back` : "Live";
    this.position.textContent = peer ? `Following ${peer.name} · ${position}` : position;
    this.position.title = this.position.textContent;
    this.live.hidden = !behind;
    this.bar.classList.toggle("following", !!peer);
    this.bar.classList.toggle("in-history", behind > 0);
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
    this.markers.clear();
    this.track.replaceChildren();
    this.track.hidden = true;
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
    const color = participantColor(row.color, previous?.color);
    this.people.set(id, { name, range, color });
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
  canFollow(id: string) {
    return !!this.mine && this.markers.has(id);
  }
  followUser(id: string) {
    if (!this.canFollow(id)) return;
    this.peer.value = id;
    this.release();
    this.follow.click();
  }
  private mark(id: string, label: string, range: Range, color: string) {
    let marker = this.markers.get(id);
    if (!marker) {
      marker = action("", () => this.followUser(id));
      marker.dataset.testid = "shared-position-marker";
      this.markers.set(id, marker);
      this.track.append(marker);
    }
    marker.title = `Follow ${label}`;
    marker.dataset.seat = seat(id);
    marker.setAttribute("aria-label", `${marker.title} · seat ${seat(id)}`);
    marker.style.setProperty("--participant", color);
    marker.style.top = `${(range[0] + range[1]) * 50}%`;
  }
  private render() {
    this.bar.hidden = !this.mine;
    this.describe();
    const selected = this.peer.value;
    const options = [];
    for (const [id, marker] of this.markers) {
      if (id === this.mine || !this.people.get(id)?.range) {
        marker.remove();
        this.markers.delete(id);
      }
    }
    for (const [id, { name, range, color }] of this.people) {
      if (id === this.mine || !range) continue;
      const location = range[1] === 1 ? "live" : `${Math.round(range[0] * 100)}%`;
      const label = `${name} · ${location}`;
      options.push(new Option(`${seat(id)} · ${label}`, id));
      this.mark(id, label, range, color);
    }
    this.track.hidden = !this.mine || !options.length;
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
