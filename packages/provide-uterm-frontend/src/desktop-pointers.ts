//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { participantColor, seat } from "./participant.js";
import type { TerminalElement } from "./terminal-element.js";

type Link = Pick<TerminalElement, "publishDesktopPin">;
type Pin = { desktop: string; x: number; y: number };
type Peer = { name: string; color: string; pin: Pin | undefined };

function parsePin(raw: unknown): Pin | undefined {
  if (!raw || typeof raw !== "object") return;
  const { desktop, x, y } = raw as Partial<Pin>;
  if (
    typeof desktop === "string" &&
    typeof x === "number" &&
    x >= 0 &&
    x <= 1 &&
    typeof y === "number" &&
    y >= 0 &&
    y <= 1
  )
    return { desktop, x, y };
}

// One presence pin per participant per worker, even with repeated source slots.
// Never open another terminal or put lease IDs, screenshots or RFB input on this channel.
export class DesktopPointers {
  private links = new Map<Link, string>();
  private peers = new Map<string, Peer>();
  private listeners = new Set<() => void>();
  private presenter: HTMLButtonElement | undefined;
  private refresh() {
    for (const fn of this.listeners) fn();
  }

  disconnect(link: Link) {
    if (!this.links.delete(link)) return;
    if (!this.links.size) {
      this.peers.clear();
      this.presenter = undefined;
    }
    this.refresh();
  }

  private update(raw: unknown) {
    if (!raw || typeof raw !== "object") return;
    const row = raw as Record<string, unknown>;
    const id = row.user_id;
    if (typeof id !== "string" || !id || Array.from(this.links.values()).includes(id)) return;
    const previous = this.peers.get(id);
    const name = typeof row.name === "string" ? row.name.trim().slice(0, 40) : previous?.name;
    if (name) this.peers.set(id, { name, color: participantColor(row.color, previous?.color), pin: "pin" in row ? parsePin(row.pin) : previous?.pin });
  }

  receive(link: Link, msg: Record<string, unknown>) {
    if (msg.type === "presence_sync" && typeof msg.your_id === "string" && msg.your_id) {
      this.links.set(link, msg.your_id);
      this.peers.clear();
      if (Array.isArray(msg.users)) for (const row of msg.users) this.update(row);
    } else if (!this.links.has(link)) return;
    else if (msg.type === "presence_update") this.update(msg);
    else if (msg.type === "presence_leave" && typeof msg.user_id === "string") this.peers.delete(msg.user_id);
    else return;
    this.refresh();
  }

  attach(screen: HTMLElement, bar: HTMLElement, desktop: string, channel: string) {
    const canvas = screen.querySelector("canvas");
    if (!canvas) return () => {};
    const point = document.createElement("button");
    point.dataset.testid = "desktop-point";
    point.textContent = "Point";
    point.title = `Share the target name and pointer with ${channel}. Move with the mouse or arrow keys. Escape stops.`;
    point.setAttribute("aria-description", point.title);
    const follow = document.createElement("select");
    follow.dataset.testid = "desktop-follow";
    follow.setAttribute("aria-label", "Zoom to a shared desktop pointer");
    follow.title = "Follow at 2×. Escape returns to the full desktop.";
    const tools = document.createElement("span");
    tools.className = "desktop-tools";
    const position = document.createElement("span");
    position.setAttribute("role", "status");
    position.className = "pointer-position";
    tools.append(point, follow, position);
    bar.insertBefore(tools, bar.querySelector(".pane-btn"));
    const layer = document.createElement("span");
    layer.className = "desktop-guide";
    layer.setAttribute("aria-hidden", "true");
    screen.append(layer);
    const marker = document.createElement("span");
    marker.dataset.testid = "desktop-marker";
    const pin = { desktop, x: 0.5, y: 0.5 };
    let timer: number | undefined;
    let signature = "";
    const send = (value: Pin | null) => this.links.keys().next().value?.publishDesktopPin(value);
    const active = () => this.presenter === point;
    const draw = () => {
      const peer = this.peers.get(follow.value);
      const here = active() ? pin : peer?.pin;
      const blocked = !!here;
      canvas.inert = blocked;
      layer.classList.toggle("pointing", active());
      layer.classList.toggle("zoomed", !!peer);
      canvas.style.transform = peer ? "scale(2)" : "";
      if (!here) {
        position.textContent = "";
        marker.remove();
        canvas.style.transformOrigin = "";
        return;
      }
      canvas.style.transformOrigin = `${here.x * 100}% ${here.y * 100}%`;
      const rect = canvas.getBoundingClientRect();
      const box = screen.getBoundingClientRect();
      marker.style.left = `${rect.left - box.left + here.x * rect.width}px`;
      marker.style.top = `${rect.top - box.top + here.y * rect.height}px`;
      marker.dataset.name = peer ? `${seat(follow.value)} · ${peer.name}` : "You";
      marker.style.setProperty("--participant", peer?.color ?? "#61ffdb");
      marker.classList.toggle("left", here.x > 0.5);
      marker.classList.toggle("above", here.y > 0.5);
      if (!marker.isConnected) layer.append(marker);
    };
    const render = () => {
      tools.hidden = !this.links.size || screen.inert;
      point.setAttribute("aria-pressed", String(active()));
      point.textContent = active() ? "Stop pointing" : "Point";
      const list = Array.from(this.peers).filter(([, p]) => p.pin?.desktop === desktop);
      const next = JSON.stringify(list.map(([id, p]) => [id, p.name]));
      if (next !== signature) {
        signature = next;
        const id = follow.value;
        follow.replaceChildren(new Option("Follow…", ""), ...list.map(([key, p]) => new Option(`2× · ${seat(key)} · ${p.name}`, key)));
        follow.value = list.some(([key]) => key === id) ? id : "";
        follow.hidden = !list.length;
        if (follow.hidden && document.activeElement === follow) point.focus();
      }
      draw();
    };
    const stop = () => {
      if (active()) {
        this.presenter = undefined;
        send(null);
      }
      follow.value = "";
      render();
    };
    point.onclick = () => {
      point.focus();
      if (active()) return stop();
      follow.value = "";
      this.presenter = point;
      send({ ...pin });
      this.refresh();
    };
    follow.onchange = () => {
      if (active()) {
        this.presenter = undefined;
        send(null);
      }
      render();
    };
    const move = (x: number, y: number) => {
      pin.x = Math.min(1, Math.max(0, x));
      pin.y = Math.min(1, Math.max(0, y));
      draw();
      if (timer === undefined)
        timer = window.setTimeout(() => {
          timer = undefined;
          if (active()) send({ ...pin });
        }, 60);
    };
    tools.onkeydown = (e) => {
      if (e.key === "Escape" && (active() || follow.value)) {
        e.preventDefault();
        e.stopPropagation();
        stop();
        point.focus();
      } else if (
        active() &&
        e.target === point &&
        ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"].includes(e.key)
      ) {
        e.preventDefault();
        const step = e.shiftKey ? 0.01 : 0.05;
        move(
          pin.x + (e.key === "ArrowRight" ? step : e.key === "ArrowLeft" ? -step : 0),
          pin.y + (e.key === "ArrowDown" ? step : e.key === "ArrowUp" ? -step : 0),
        );
        position.textContent = `Pointer at ${Math.round(pin.x * 100)}% across and ${Math.round(pin.y * 100)}% down`;
      }
    };
    layer.onpointermove = layer.onpointerdown = (e) => {
      if (e.type === "pointerdown") (active() ? point : follow).focus();
      if (!active()) return;
      const box = canvas.getBoundingClientRect();
      if (box.width && box.height) move((e.clientX - box.left) / box.width, (e.clientY - box.top) / box.height);
    };
    const resize = new ResizeObserver(draw);
    resize.observe(canvas);
    resize.observe(screen);
    const observer = new MutationObserver(() => (screen.inert ? stop() : render()));
    observer.observe(screen, { attributes: true, attributeFilter: ["inert"] });
    this.listeners.add(render);
    render();
    return () => {
      stop();
      window.clearTimeout(timer);
      this.listeners.delete(render);
      resize.disconnect();
      observer.disconnect();
      tools.remove();
      layer.remove();
    };
  }
}
