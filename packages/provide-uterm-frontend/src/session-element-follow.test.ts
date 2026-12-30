//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { expect, it, vi } from "vitest";
import type { XTerminal } from "./hijack-codec.js";
import { SessionFollow } from "./session-element-follow.js";

function fixture() {
  const term = { scrollToLine: vi.fn(), focus: vi.fn(), buffer: { active: { length: 500 } } } as unknown as XTerminal;
  const follow = new SessionFollow(vi.fn());
  const peer = { userId: "peer", name: "Mina", scrollLine: 0.25 };
  follow.follow(term, peer);
  return { term, follow, peer };
}

it("maps relative positions into the local history and returns focus to the live prompt", () => {
  const { term, follow } = fixture();
  expect(term.scrollToLine).toHaveBeenCalledWith(125);
  expect(follow.label).toBe("Following Mina");
  follow.receive(term, { type: "presence_update", user_id: "else", scroll_line: 0.5 });
  expect(term.scrollToLine).toHaveBeenCalledTimes(1);
  follow.receive(term, { type: "presence_update", user_id: "peer", scroll_line: 0.75, name: "Jules" });
  expect(term.scrollToLine).toHaveBeenLastCalledWith(375);
  expect(follow.label).toBe("Following Jules");
  follow.scroll(375, 25, 500);
  follow.detach();
  expect(follow.label).toBe("100 lines above live");
  follow.receive(term, { type: "presence_update", user_id: "peer", scroll_line: 0.5 });
  expect(term.scrollToLine).toHaveBeenCalledTimes(2);
  follow.live(term);
  expect(follow.label).toBe("");
  expect(term.scrollToLine).toHaveBeenLastCalledWith(500);
  expect(term.focus).toHaveBeenCalledOnce();
});

it("does not follow a departed target or use malformed coordinates", () => {
  const { term, follow, peer } = fixture();
  follow.receive(term, { type: "presence_sync", users: [{ user_id: "peer", scroll_line: 0.1 }] });
  expect(term.scrollToLine).toHaveBeenLastCalledWith(50);
  follow.receive(term, { type: "presence_leave", user_id: "peer" });
  expect(follow.active).toBe(false);
  follow.follow(term, { ...peer, scrollLine: Number.NaN });
  expect(follow.active).toBe(false);
  follow.follow(null, peer);
  expect(follow.active).toBe(false);
  follow.follow(term, peer);
  follow.receive(term, { type: "presence_sync", users: [] });
  expect(follow.active).toBe(false);
  follow.scroll(474, 25, 500);
  expect(follow.label).toBe("1 line above live");
});
