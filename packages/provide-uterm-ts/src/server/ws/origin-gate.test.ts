//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { OriginGate } from "./origin-gate.ts";

const HOST = "uterm.example:8780";

const admits = (origin: string | undefined, allowed: string[] = [], host: string | undefined = HOST, secure = false) =>
  new OriginGate(allowed).admits(
    new Headers({ ...(origin === undefined ? {} : { origin }), ...(host === undefined ? {} : { host }) }),
    secure,
  );

describe("the origin of an upgrade", () => {
  it("is not asked of a client that names none", () => {
    expect(admits(undefined)).toBe(true);
  });

  it("may be this server's own, over the scheme it is served by", () => {
    expect(admits(`http://${HOST}`)).toBe(true);
    expect(admits(`HTTP://Uterm.Example:8780/`)).toBe(true);
    expect(admits(`https://${HOST}`)).toBe(false);
    expect(admits(`https://${HOST}`, [], HOST, true)).toBe(true);
    expect(admits(`http://${HOST}`, [], HOST, true)).toBe(false);
  });

  it("may not be another's, however alike", () => {
    for (const origin of ["http://uterm.example", "http://evil.example", `http://${HOST}.evil.example`, "null", ""]) {
      expect([origin, admits(origin)]).toEqual([origin, false]);
    }
  });

  it("is no match for a request without a host", () => {
    expect(new OriginGate([]).admits(new Headers({ origin: "http://" }), false)).toBe(false);
  });

  it("may be one that is listed, or any when all are", () => {
    const allowed = ["https://Console.example/"];
    expect(admits("https://console.example", allowed)).toBe(true);
    expect(admits("https://other.example", allowed)).toBe(false);
    expect(admits("https://other.example", ["*"])).toBe(true);
  });
});
