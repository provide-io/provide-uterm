//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, it } from "vitest";
import { encodeLocalInput, encodeLocalResize, LocalInput } from "./wire.ts";

it("preserves literal escape bytes and ordered resizes at every split", () => {
  const input = Buffer.from([0x1d, 0x52, 0, 0x1d]);
  const frame = Buffer.concat([encodeLocalInput(input), encodeLocalResize(512, 256), Buffer.from("tail")]);
  expect([...encodeLocalResize(512, 256)]).toEqual([29, 82, 2, 0, 1, 0]);
  for (let split = 0; split <= frame.length; split++) {
    let got = Buffer.alloc(0);
    const events: number[][] = [];
    const decoder = new LocalInput(
      (bytes) => {
        got = Buffer.concat([got, bytes]);
      },
      (cols, rows) => events.push([got.length, cols, rows]),
    );
    decoder.feed(frame.subarray(0, split));
    decoder.feed(frame.subarray(split));
    expect(got).toEqual(Buffer.concat([input, Buffer.from("tail")]));
    expect(events).toEqual([[4, 512, 256]]);
  }
});
it("refuses malformed frames and never passes their contents to the PTY", () => {
  const decoder = () =>
    new LocalInput(
      () => {
        throw new Error("leaked input");
      },
      () => {
        throw new Error("resized");
      },
    );
  for (const frame of [
    [29, 0],
    [29, 82, 0, 0, 0, 1],
    [29, 82, 0, 1, 1, 1],
  ])
    expect(() => decoder().feed(Buffer.from(frame))).toThrow(RangeError);
  for (const cols of [0, 513, 1.5]) expect(() => encodeLocalResize(cols, 24)).toThrow(RangeError);
});

it("groups a paste of quoted input into one host write", () => {
  const input = Buffer.alloc(32768, 29);
  const writes: Buffer[] = [];
  const decoder = new LocalInput(
    (bytes) => writes.push(bytes),
    () => {},
  );
  decoder.feed(encodeLocalInput(input));
  expect(writes).toHaveLength(1);
  expect(writes[0]?.equals(input)).toBe(true);
});
