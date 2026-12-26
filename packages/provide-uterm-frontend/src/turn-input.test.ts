//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, expect, it, vi } from "vitest";
import { encodeWsFrame } from "./hijack-codec.js";
import type { HijackState } from "./hijack-state.js";
import { TurnInput } from "./turn-input.js";

afterEach(() => vi.restoreAllMocks());

function open() {
  const turn = new TurnInput();
  const send = vi.fn();
  const state = {
    workerOnline: true,
    serverRole: "operator",
    inputMode: "open",
    ws: { readyState: WebSocket.OPEN, send },
  } as unknown as HijackState;
  return { turn, send, state };
}

const sync = {
  type: "presence_sync",
  your_id: "me",
  users: [{ user_id: "owner", is_owner: true }],
  config: { keystroke_replay_confirm: true, keystroke_queue: "replay" },
};

it("queues only on servers offering private replay and only for another participant's turn", () => {
  const { turn, send, state } = open();
  turn.receive(state, { ...sync, config: {} });
  turn.send(state, "first");
  expect(send).toHaveBeenLastCalledWith(encodeWsFrame({ type: "input", data: "first" }));
  turn.receive(state, sync);
  turn.send(state, "wait");
  expect(send).toHaveBeenLastCalledWith(encodeWsFrame({ type: "queued_input", keys: "wait" }));
  turn.receive(state, { type: "presence_leave", user_id: "owner" });
  turn.send(state, "now");
  expect(send).toHaveBeenLastCalledWith(encodeWsFrame({ type: "input", data: "now" }));
});

it.each([{ serverRole: "viewer" }, { hijacked: true }, { workerOnline: false }, { inputMode: "hijack" }])(
  "never delivers unauthorized input %o",
  (patch) => {
    const { turn, state, send } = open();
    turn.receive(state, sync);
    Object.assign(state, patch);
    turn.send(state, "wait");
    turn.receive(state, { type: "control_transfer", to_user_id: "me", queued_keys: "no" });
    expect(send).not.toHaveBeenCalled();
  },
);

it("does not deliver to another connection opened during confirmation", () => {
  const { turn, state, send } = open();
  turn.receive(state, sync);
  vi.spyOn(window, "confirm").mockImplementation(() => {
    state.ws = null;
    return true;
  });
  turn.receive(state, { type: "control_transfer", to_user_id: "me", queued_keys: "no" });
  expect(send).not.toHaveBeenCalled();
});

it("honors the current owner when joining an active Worker session", () => {
  const { turn, send, state } = open();
  turn.receive(state, { ...sync, users: [], owner_id: "owner" });
  turn.send(state, "wait");
  expect(send).toHaveBeenLastCalledWith(encodeWsFrame({ type: "queued_input", keys: "wait" }));
  turn.receive(state, { ...sync, users: [] });
  turn.send(state, "now");
  expect(send).toHaveBeenLastCalledWith(encodeWsFrame({ type: "input", data: "now" }));
});
