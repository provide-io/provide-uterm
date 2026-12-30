//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { expect, it } from "vitest";
import { participantColor, seat } from "./participant.js";

it("keeps seat labels stable across placements and after Z", () => {
  const ids = Array.from({ length: 54 }, (_, i) => `operator-${i}`);
  const labels = ids.map(seat);
  expect(new Set(labels).size).toBe(54);
  expect(labels.slice(25, 28)).toEqual(["Z", "AA", "AB"]);
  expect(ids.reverse().map(seat)).toEqual(labels.reverse());
});
it("preserves a known color when updates omit it or contain invalid CSS", () => {
  expect(participantColor("#ff8800")).toBe("#ff8800");
  expect(participantColor("currentColor", "#ff8800")).toBe("#ff8800");
  expect(participantColor(undefined)).toBe("#8faace");
});
