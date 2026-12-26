//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is let go of, and how. */

import { beforeEach, describe, expect, it } from "vitest";
import { HeldDown } from "./held-down.ts";

const key = (code: number, down = 1): number[] => [4, down, 0, 0, 0, 0, 0, code];
const pointer = (buttons: number, x: number): number[] => [5, buttons, 0, x, 0, 3];

let written: number[][];
let held: HeldDown;
beforeEach(() => {
  written = [];
  held = new HeldDown({
    write: async (message) => {
      written.push([...message]);
    },
  });
});

/** What is let go of after these messages. */
async function letGoAfter(...messages: number[][]): Promise<number[][]> {
  for (const message of messages) {
    await held.write(Uint8Array.from(message));
  }
  expect(written.splice(0)).toEqual(messages);
  await held.letGo();
  return written.splice(0);
}

describe("what a client holds down", () => {
  it("goes in the order opposite to how it was pressed, and the buttons last", async () => {
    expect(await letGoAfter(key(1), pointer(1, 7), key(2), key(1), pointer(3, 8))).toEqual([
      key(2, 0),
      key(1, 0),
      pointer(0, 8),
    ]);
  });

  it("is let go of once", async () => {
    await letGoAfter(key(1), pointer(1, 7));
    expect(await letGoAfter()).toEqual([]);
  });

  it("is not what it has let go of itself", async () => {
    expect(await letGoAfter(key(1), key(2), key(1, 0), pointer(1, 7), pointer(0, 8))).toEqual([key(2, 0)]);
  });

  it.each([
    ["as long as a key's", [2, 1, 0, 0, 0, 0, 0, 1]],
    ["as long as a pointer's", [2, 1, 0, 7, 0, 3]],
    ["with the number of a key's, and longer", [...key(1), 0]],
    ["with the number of a key's, and shorter", key(1).slice(1).with(0, 4)],
    ["with the number of a pointer's, and longer", [...pointer(1, 7), 0]],
    ["with the number of a pointer's, and shorter", [5, 1, 0]],
  ])("is nothing that another message says, %s", async (_name, message) => {
    expect(await letGoAfter(message)).toEqual([]);
  });
});
