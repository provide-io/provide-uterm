//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { EventEmitter } from "node:events";
import { describe, expect, it, vi } from "vitest";
import { dialFirst, dialTcp } from "./dial.ts";

/** A socket as much as a dial uses one. */
class FakeSocket extends EventEmitter {
  timeouts: number[] = [];
  expire: (() => void) | undefined;

  setTimeout(ms: number, expired?: () => void): void {
    this.timeouts.push(ms);
    this.expire = expired;
  }

  destroy(error: Error): void {
    this.emit("error", error);
  }
}

const net = vi.hoisted(() => ({ connect: vi.fn() }));
vi.mock("node:net", () => net);

function nextSocket(): FakeSocket {
  const socket = new FakeSocket();
  net.connect.mockReset().mockReturnValue(socket);
  return socket;
}

describe("dialling one address", () => {
  it("answers with the socket once it is connected, and lets it idle from then on", async () => {
    const socket = nextSocket();
    const dialled = dialTcp("93.184.216.34", 5900, 1.5);
    socket.emit("connect");

    expect(await dialled).toBe(socket);
    expect(net.connect).toHaveBeenCalledExactlyOnceWith({ host: "93.184.216.34", port: 5900 });
    expect(socket.timeouts).toEqual([1500, 0]);
    // Whoever holds the socket now hears of its errors.
    expect(socket.listenerCount("error")).toBe(0);
  });

  it("rejects with what refused it", async () => {
    const socket = nextSocket();
    const dialled = dialTcp("93.184.216.34", 5900, 1);
    socket.emit("error", new Error("refused"));
    await expect(dialled).rejects.toThrow("refused");
  });

  it("gives up on an address that never answers", async () => {
    const socket = nextSocket();
    const dialled = dialTcp("93.184.216.34", 5900, 1);
    socket.expire?.();
    await expect(dialled).rejects.toThrow("timed out connecting");
  });
});

describe("dialling the first address that accepts", () => {
  it("tries them in order and stops at the one that does", async () => {
    const tried: string[] = [];
    const answer = await dialFirst(["a", "b", "c"], async (address) => {
      tried.push(address);
      if (address === "a") {
        throw new Error("a refused");
      }
      return address.toUpperCase();
    });
    expect([answer, tried]).toEqual(["B", ["a", "b"]]);
  });

  it("rejects with the last refusal, or says there was nothing to dial", async () => {
    const refuse = async (address: string): Promise<never> => {
      throw new Error(`${address} refused`);
    };
    await expect(dialFirst(["a", "b"], refuse)).rejects.toThrow("b refused");
    await expect(dialFirst([], refuse)).rejects.toThrow("no address to dial");
  });
});
