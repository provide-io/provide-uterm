//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { XTerminal } from "./hijack-codec.js";

export interface FollowTarget {
  userId: string;
  name: string;
  scrollLine: number;
}

/** Follow a collaborator's relative position. Histories may differ in length
 * and line wrapping, so this is a viewport hint, never an absolute row ID. */
export class SessionFollow {
  private target: FollowTarget | undefined;
  private offset = 0;

  constructor(private readonly changed: () => void) {}

  get label(): string {
    if (this.target) return `Following ${this.target.name}`;
    return this.offset > 0 ? `${this.offset} ${this.offset === 1 ? "line" : "lines"} above live` : "";
  }

  get active(): boolean { return !!this.target; }

  follow(term: XTerminal | null, target: FollowTarget): void {
    if (!term?.scrollToLine || !target?.userId || !Number.isFinite(target.scrollLine)) return;
    const previous = this.target;
    this.target = target;
    const fraction = Math.min(1, Math.max(0, target.scrollLine));
    term.scrollToLine(Math.round(fraction * term.buffer.active.length));
    if (previous?.name !== target.name) this.changed();
  }

  receive(term: XTerminal | null, message: Record<string, unknown>): void {
    if (!this.target) return;
    if (message.type === "presence_sync") {
      const peer = Array.isArray(message.users) && message.users.find(user => user?.user_id === this.target?.userId);
      if (peer) this.receive(term, { ...peer, type: "presence_update" });
      else this.detach();
      return;
    }
    if (message.user_id !== this.target.userId) return;
    if (message.type === "presence_leave") this.detach();
    else if (message.type === "presence_update" && typeof message.scroll_line === "number") {
      this.follow(term, {
        ...this.target,
        name: typeof message.name === "string" ? message.name : this.target.name,
        scrollLine: message.scroll_line,
      });
    }
  }

  scroll(viewportY: number, rows: number, totalLines: number): void {
    const offset = Math.max(0, totalLines - rows - viewportY);
    if (offset === this.offset) return;
    this.offset = offset;
    if (!this.target) this.changed();
  }

  detach(): void {
    if (!this.target) return;
    this.target = undefined;
    this.changed();
  }

  live(term: XTerminal | null): void {
    this.offset = 0;
    this.target = undefined;
    term?.scrollToLine?.(term.buffer.active.length);
    term?.focus();
    this.changed();
  }
}
