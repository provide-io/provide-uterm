//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Page-local references keep namesakes distinct without displaying the protocol
// identifier. A participant keeps their letter when a workspace is rearranged.
const seats = new Map<string, string>();

export function seat(id: string): string {
  let label = seats.get(id);
  if (!label) {
    let n = seats.size + 1;
    label = "";
    while (n) {
      n -= 1;
      label = String.fromCharCode(65 + (n % 26)) + label;
      n = Math.floor(n / 26);
    }
    seats.set(id, label);
  }
  return label;
}

export function participantColor(value: unknown, previous = "#8faace"): string {
  return typeof value === "string" && /^#[0-9a-f]{6}$/i.test(value) ? value : previous;
}
