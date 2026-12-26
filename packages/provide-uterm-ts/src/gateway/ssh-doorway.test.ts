//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who is at an SSH gateway. */

import { describe, expect, it } from "vitest";
import { Doorway, peerAddress } from "./ssh-doorway.ts";
import { GATEWAY_LIMITS } from "./ssh-gateway.ts";

describe("a doorway", () => {
  it("has room for so many who have not logged in, of one IPv4 address or a /64 of IPv6", () => {
    const doorway = new Doorway(GATEWAY_LIMITS);
    const rooms = Array.from({ length: GATEWAY_LIMITS.waitingPerPlace }, (_none, number) => {
      const alone = doorway.come("198.51.100.1");
      expect([doorway.come(`192.0.2.${number}`), alone]).not.toContain(undefined);
      return doorway.come(`2001:db8::${number.toString(16)}`);
    });
    expect(doorway.come("2001:db8:0:0:ffff::1")).toBeUndefined();
    expect(doorway.come("2001:db8:0:1::1")).toBeDefined();
    expect(doorway.come("198.51.100.1")).toBeUndefined();
    rooms[0]?.loggedIn();
    // Once is enough.
    rooms[0]?.loggedIn();
    expect(doorway.come("2001:db8::2")).toBeDefined();
    expect(doorway.come("2001:db8::2")).toBeUndefined();
    rooms[1]?.leave();
    expect(doorway.come("2001:db8::2")).toBeDefined();
    expect(doorway.come("2001:db8::2")).toBeUndefined();
  });

  it("has room for so many in all, and remembers nobody who has gone", () => {
    const doorway = new Doorway({ waitingPerPlace: 1, connections: 2 });
    const [first, second] = [doorway.come("10.0.0.1"), doorway.come("::1")];
    expect(doorway.come(undefined)).toBeUndefined();
    expect(doorway.places).toBe(2);
    first?.loggedIn();
    expect(doorway.places).toBe(1);
    expect(doorway.come("10.0.0.3")).toBeUndefined();
    first?.leave();
    expect(doorway.come("10.0.0.3")).toBeDefined();
    expect(doorway.come("10.0.0.4")).toBeUndefined();
    second?.leave();
    expect(doorway.places).toBe(1);
  });

  it.each([
    ["192.0.2.7", "192.0.2.7"],
    ["::ffff:192.0.2.7", "192.0.2.7"],
    ["fe80::1%en0", "fe80::1"],
    ["2001:DB8:0::1", "2001:db8::1"],
    [undefined, undefined],
  ])("knows an address in the one form that a pass takes: %s", (remote, address) => {
    expect(peerAddress(remote)).toBe(address);
  });
});
