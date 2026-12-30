//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { participantColor, seat } from "./participant.js";
import { CursorOverlayElement, type OverlayUser } from "./app/deckmux/cursor-overlay-element.js";

import type { SharedLocation } from "./shared-location.js";

/** DeckMux turns are advisory. Neither a turn nor keyboard focus grants a lease. */
export class PanelPresence {
  private readonly users = new Map<string, OverlayUser>();
  private owner = "";
  private readonly overlay = new CursorOverlayElement();
  private readonly label = document.createElement("span");

  private signature = "";
  constructor(
    bar: HTMLElement,
    screen: HTMLElement,
    private readonly location: SharedLocation,
  ) {
    this.label.className = "pane-people";
    this.label.dataset.testid = "pane-participants";
    this.label.hidden = true;
    bar.insertBefore(this.label, bar.querySelector(".pane-badge"));
    screen.append(this.overlay);
  }

  reset(): void {
    this.users.clear();
    this.owner = "";
    this.render();
  }

  private update(value: unknown): void {
    if (!value || typeof value !== "object") return;
    const item = value as Record<string, unknown>;
    const id = item.user_id;
    if (typeof id !== "string" || !id) return;
    const previous = this.users.get(id);
    const name = typeof item.name === "string" ? item.name.trim().slice(0, 48) : previous?.name;
    if (!name) return;
    const color = participantColor(item.color, previous?.color);
    const user: OverlayUser = { userId: id, name, color };
    if (!("pin" in item)) {
      if (previous?.pin) user.pin = previous.pin;
    } else if (item.pin && typeof item.pin === "object" && "line" in item.pin) {
      const line = item.pin.line;
      if (typeof line === "number" && Number.isSafeInteger(line) && line >= 0) user.pin = { line };
    }
    this.users.set(id, user);
    if (item.is_owner === true) this.owner = id;
    if (item.is_owner === false && this.owner === id) this.owner = "";
  }

  receive(msg: Record<string, unknown>): void {
    if (msg.type === "presence_sync") {
      this.users.clear();
      this.owner = "";
      if (Array.isArray(msg.users)) for (const user of msg.users) this.update(user);
      if (typeof msg.owner_id === "string") this.owner = msg.owner_id;
    } else if (msg.type === "presence_update") {
      this.update(msg);
    } else if (msg.type === "presence_leave" && typeof msg.user_id === "string") {
      this.users.delete(msg.user_id);
      if (msg.user_id === this.owner) this.owner = "";
    } else if (msg.type === "control_transfer") {
      this.owner = typeof msg.to_user_id === "string" ? msg.to_user_id : "";
    } else return;
    this.render();
  }

  private render(): void {
    const users = Array.from(this.users.values());
    this.overlay.users = users.filter((user) => user.pin);
    this.overlay.ownerId = this.owner || null;
    const lead = this.users.get(this.owner);
    // Moving cursors must not replace a participant button under keyboard focus.
    const signature = JSON.stringify([
      this.owner,
      users.map(({ userId, name, color }) => [userId, name, color, this.location.canFollow(userId)]),
    ]);
    if (signature === this.signature) return;
    this.signature = signature;
    this.label.hidden = !users.length;
    this.label.replaceChildren();
    this.label.toggleAttribute("data-turn", !!lead);
    if (lead) this.label.append("Turn · ");
    (lead ? [lead] : users).forEach((user, index) => {
      if (index) this.label.append(", ");
      const name = document.createElement("bdi");
      name.style.setProperty("--participant", user.color);
      name.dataset.seat = seat(user.userId);
      name.textContent = user.name;
      if (this.location.canFollow(user.userId)) {
        const follow = document.createElement("button");
        follow.type = "button";
        follow.title = `Follow ${user.name}’s view`;
        follow.setAttribute("aria-label", `${follow.title} · seat ${name.dataset.seat}`);
        follow.onclick = () => this.location.followUser(user.userId);
        follow.append(name);
        this.label.append(follow);
      } else this.label.append(name);
    });
    this.label.title = users.map((user) => `${seat(user.userId)} · ${user.name}${user === lead ? " (current turn)" : ""}`).join(", ");
    this.label.style.setProperty("--participant", lead?.color ?? "#91a7bd");
  }
}
