//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { EventEmitter } from "node:events";
import { afterEach, expect, it, vi } from "vitest";
import type { WorkerLinkTarget } from "../bridge/index.ts";
import { encodeControlFrame } from "../control-channel/index.ts";
import { connectHub } from "./hub.ts";

const peers: Peer[] = [];
class Peer extends EventEmitter {
  static OPEN = 1;
  readyState = 1;
  bufferedAmount = 0;
  send = vi.fn();
  pause = vi.fn();
  resume = vi.fn();
  terminate = vi.fn();
  constructor() {
    super();
    peers.push(this);
  }
}
vi.mock("ws", () => ({
  get WebSocket() {
    return Peer;
  },
}));
function target(): WorkerLinkTarget {
  return {
    send: vi.fn(async () => {}),
    setSize: vi.fn(async () => {}),
    setHijacked: vi.fn(async () => {}),
    requestStep: vi.fn(async () => {}),
    getSnapshot: () => ({ screen: "example" }),
  };
}
afterEach(() => {
  vi.useRealTimers();
  peers.length = 0;
});
it("forwards bounded output only over an open link, retries transient failures and ignores replaced peers", async () => {
  vi.useFakeTimers();
  const worker = target();
  const hub = connectHub("demo", "http://localhost", undefined, worker);
  const first = peers[0] as Peer;
  first.readyState = 0;
  hub.output("");
  hub.output("offline");
  expect(first.send).not.toHaveBeenCalled();
  first.readyState = 1;
  first.emit("open");
  first.bufferedAmount = 1 << 20;
  hub.output("slow");
  expect(first.terminate).toHaveBeenCalledTimes(1);
  first.emit("close", 1012);
  await vi.advanceTimersByTimeAsync(1000);
  const second = peers[1] as Peer;
  first.emit("message", Buffer.from("stale"));
  second.readyState = 0;
  second.emit("message", Buffer.from("early"));
  expect(worker.send).not.toHaveBeenCalled();
  second.readyState = 1;
  second.emit("message", Buffer.from(encodeControlFrame({ type: "snapshot_req" })));
  await vi.advanceTimersByTimeAsync(0);
  expect(second.send).toHaveBeenCalledOnce();
  second.emit("message", Buffer.from("\x10\x02xxxxxxxx:"));
  expect(second.terminate).toHaveBeenCalledOnce();
  second.emit("error", new Error("down"));
  expect(second.terminate).toHaveBeenCalledTimes(2);
  const req = { destroy: vi.fn() };
  const res = { destroy: vi.fn(), statusCode: 403 };
  second.emit("unexpected-response", req, res);
  expect(req.destroy).toHaveBeenCalledOnce();
  expect(res.destroy).toHaveBeenCalledOnce();
  second.emit("close", 1006);
  await vi.advanceTimersByTimeAsync(30000);
  expect(peers).toHaveLength(2);
  hub.close();
});
it("closes once and leaves no reconnect scheduled", async () => {
  vi.useFakeTimers();
  const hub = connectHub("demo", "http://localhost", "token", target());
  const peer = peers[0] as Peer;
  hub.close();
  peer.emit("close", 1000);
  await vi.advanceTimersByTimeAsync(30000);
  expect(peers).toHaveLength(1);
  expect(peer.terminate).toHaveBeenCalledOnce();
});
