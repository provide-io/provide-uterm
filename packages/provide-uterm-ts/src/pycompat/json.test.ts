//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { asPyFloat, floatRepr, pyJsonDumps, pyJsonLoads } from "./index.ts";

interface PyJsonGolden {
  portable: Array<{ value: unknown; canonical: string; unsorted: string; unicode: string }>;
  float_divergences: Array<{ repr: string; canonical: string }>;
  wire: Array<{ raw: string; canonical: string }>;
}

const golden = loadGolden<PyJsonGolden>("pyjson_golden.json");

describe("pyJsonDumps separators", () => {
  it("emits no whitespace between tokens", () => {
    expect(pyJsonDumps({ a: 1, b: [2, 3] })).toBe('{"a":1,"b":[2,3]}');
  });

  it("renders empty containers", () => {
    expect(pyJsonDumps({})).toBe("{}");
    expect(pyJsonDumps([])).toBe("[]");
  });
});

describe("pyJsonDumps key ordering", () => {
  it("sorts keys by default", () => {
    expect(pyJsonDumps({ b: 1, a: 2 })).toBe('{"a":2,"b":1}');
  });

  it("sorts by raw code point, so uppercase precedes lowercase", () => {
    expect(pyJsonDumps({ B: 1, a: 2, A: 3, b: 4 })).toBe('{"A":3,"B":1,"a":2,"b":4}');
  });

  it("sorts numeric-looking keys as strings", () => {
    expect(pyJsonDumps({ "10": 1, "9": 2, "1": 3 })).toBe('{"1":3,"10":1,"9":2}');
  });

  it("preserves insertion order when sorting is turned off", () => {
    expect(pyJsonDumps({ b: 1, a: 2 }, { sortKeys: false })).toBe('{"b":1,"a":2}');
  });

  it("sorts nested objects too", () => {
    expect(pyJsonDumps({ outer: { b: 1, a: 2 } })).toBe('{"outer":{"a":2,"b":1}}');
  });
});

describe("pyJsonDumps string escaping", () => {
  it("escapes the two mandatory characters", () => {
    expect(pyJsonDumps('"')).toBe('"\\""');
    expect(pyJsonDumps("\\")).toBe('"\\\\"');
  });

  it("uses the short escapes for the named control characters", () => {
    expect(pyJsonDumps("\n\t\r\f\b")).toBe('"\\n\\t\\r\\f\\b"');
  });

  it("escapes other control characters as four hex digits", () => {
    expect(pyJsonDumps("\x00\x01\x1f")).toBe('"\\u0000\\u0001\\u001f"');
  });

  it("escapes DEL, which JSON.stringify leaves bare", () => {
    expect(pyJsonDumps("\x7f")).toBe('"\\u007f"');
  });

  it("does not escape the solidus", () => {
    expect(pyJsonDumps("/")).toBe('"/"');
  });

  it("escapes non-ASCII by default", () => {
    expect(pyJsonDumps("é")).toBe('"\\u00e9"');
    expect(pyJsonDumps("你好")).toBe('"\\u4f60\\u597d"');
  });

  it("escapes an astral character as a surrogate pair", () => {
    expect(pyJsonDumps("𝄞")).toBe('"\\ud834\\udd1e"');
  });

  it("emits non-ASCII literally when ensureAscii is off", () => {
    expect(pyJsonDumps("你好", { ensureAscii: false })).toBe('"你好"');
    expect(pyJsonDumps("\x7f", { ensureAscii: false })).toBe('"\x7f"');
  });

  it("still escapes control characters when ensureAscii is off", () => {
    expect(pyJsonDumps("\x00", { ensureAscii: false })).toBe('"\\u0000"');
  });
});

describe("pyJsonDumps numbers", () => {
  it("renders integers without a fractional part", () => {
    expect(pyJsonDumps(0)).toBe("0");
    expect(pyJsonDumps(-1)).toBe("-1");
    expect(pyJsonDumps(2 ** 53 - 1)).toBe("9007199254740991");
  });

  it("renders a large integer in full rather than in exponent form", () => {
    // String(1e21) is "1e+21"; CPython renders the integer 10**21 in full.
    expect(pyJsonDumps(1e21)).toBe("1000000000000000000000");
  });

  it("renders a non-integral value with its shortest round-trip form", () => {
    expect(pyJsonDumps(1.5)).toBe("1.5");
    expect(pyJsonDumps(0.1 + 0.2)).toBe("0.30000000000000004");
    expect(pyJsonDumps(1 / 3)).toBe("0.3333333333333333");
  });

  it("pads a negative exponent to two digits, as CPython does", () => {
    expect(pyJsonDumps(1e-7)).toBe("1e-07");
    expect(pyJsonDumps(1.5e-7)).toBe("1.5e-07");
  });

  it("keeps the sign on a negative value in exponent notation", () => {
    expect(pyJsonDumps(-1e-7)).toBe("-1e-07");
    expect(pyJsonDumps(-1.5e-7)).toBe("-1.5e-07");
  });

  it("keeps the sign on a negative value in fixed notation", () => {
    expect(pyJsonDumps(-0.5)).toBe("-0.5");
    expect(pyJsonDumps(-0.0001)).toBe("-0.0001");
  });

  it("uses fixed notation down to the CPython threshold", () => {
    expect(pyJsonDumps(0.0001)).toBe("0.0001");
    expect(pyJsonDumps(0.00001)).toBe("1e-05");
  });

  it("rejects a non-finite number, as CPython's allow_nan=False would", () => {
    expect(() => pyJsonDumps(Number.NaN)).toThrow(/not JSON serializable/);
    expect(() => pyJsonDumps(Number.POSITIVE_INFINITY)).toThrow(/not JSON serializable/);
  });
});

describe("pyJsonDumps literals", () => {
  it("renders the three JSON literals", () => {
    expect(pyJsonDumps(true)).toBe("true");
    expect(pyJsonDumps(false)).toBe("false");
    expect(pyJsonDumps(null)).toBe("null");
  });

  it("rejects a value with no JSON representation", () => {
    expect(() => pyJsonDumps(undefined)).toThrow(/not JSON serializable/);
    expect(() => pyJsonDumps(() => {})).toThrow(/not JSON serializable/);
  });
});

describe("differential parity with CPython", () => {
  it("matches every canonical rendering", () => {
    for (const record of golden.portable) {
      expect({ value: record.value, out: pyJsonDumps(record.value) }).toStrictEqual({
        value: record.value,
        out: record.canonical,
      });
    }
    expect(golden.portable.length).toBeGreaterThan(30);
  });

  it("matches every unsorted rendering that JavaScript can represent", () => {
    for (const record of golden.portable) {
      // JavaScript objects enumerate integer-like keys first, in ascending
      // numeric order, whatever the insertion order was. That record is
      // asserted separately as a divergence below.
      if (record.unsorted === '{"10":1,"9":2,"1":3}') {
        continue;
      }
      expect(pyJsonDumps(record.value, { sortKeys: false })).toBe(record.unsorted);
    }
  });

  it("documents that JavaScript cannot preserve insertion order for integer-like keys", () => {
    // Only the unsorted path is affected. The canonical payload sorts keys,
    // and a string sort of these keys is identical on both sides, so the
    // signature path is untouched.
    expect(pyJsonDumps({ "10": 1, "9": 2, "1": 3 }, { sortKeys: false })).toBe('{"1":3,"9":2,"10":1}');
    expect(pyJsonDumps({ "10": 1, "9": 2, "1": 3 })).toBe('{"1":3,"10":1,"9":2}');
    const record = golden.portable.find((entry) => entry.unsorted === '{"10":1,"9":2,"1":3}');
    expect(record?.canonical).toBe('{"1":3,"10":1,"9":2}');
  });

  it("matches every non-escaping rendering", () => {
    for (const record of golden.portable) {
      expect(pyJsonDumps(record.value, { ensureAscii: false })).toBe(record.unicode);
    }
  });

  it("documents where a bare JavaScript number cannot carry Python's int/float split", () => {
    // JavaScript has one number type, so an integral value is indistinguishable
    // from a Python int and renders the way CPython renders an int. Text off a
    // wire goes through `pyJsonLoads`, which keeps the split; a value built in
    // JavaScript says so with `asPyFloat`.
    const divergences = golden.float_divergences.map((record) => record.canonical);
    expect(divergences).toStrictEqual([
      "0.0",
      "1.0",
      "-0.0",
      "-1.0",
      "1e+21",
      "1e-07",
      "1e+16",
      '{"whole":2.0}',
      "[1.0,1.5]",
    ]);
    // -0.0 collapses too: it is integral, so it takes the int path, and
    // CPython renders the int 0 without a sign.
    expect([pyJsonDumps(0.0), pyJsonDumps(1.0), pyJsonDumps(-0.0), pyJsonDumps(-1.0)]).toStrictEqual([
      "0",
      "1",
      "0",
      "-1",
    ]);
    expect(pyJsonDumps(1e16)).toBe("10000000000000000");
    expect(pyJsonDumps({ whole: 2.0 })).toBe('{"whole":2}');
    // A non-integral float in the same array still matches CPython exactly.
    expect(pyJsonDumps([1.0, 1.5])).toBe("[1,1.5]");
    // And CPython agrees with this port whenever the value really is an int.
    expect(pyJsonDumps(1e21)).toBe("1000000000000000000000");
  });
});

describe("a number marked as a Python float", () => {
  it("keeps its point, where an int does not have one", () => {
    // JavaScript has one numeric type, so an integral float and an int are
    // the same value here. Where the text is hashed, the difference is the
    // difference between two runtimes agreeing and not.
    expect(pyJsonDumps({ ts: asPyFloat(1_700_000_000) })).toBe('{"ts":1700000000.0}');
    expect(pyJsonDumps({ ts: 1_700_000_000 })).toBe('{"ts":1700000000}');
  });

  it("renders a fractional one as CPython renders it", () => {
    expect(pyJsonDumps({ x: asPyFloat(1.5) })).toBe('{"x":1.5}');
    expect(pyJsonDumps({ x: asPyFloat(0.1) })).toBe('{"x":0.1}');
    expect(pyJsonDumps({ x: asPyFloat(-2.25) })).toBe('{"x":-2.25}');
  });

  it("spells an infinity and a NaN as CPython's default json.dumps does", () => {
    const values = [Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY, Number.NaN].map(asPyFloat);
    expect(pyJsonDumps(values)).toBe("[Infinity,-Infinity,NaN]");
  });

  it("goes back onto a wire as the float it is", () => {
    expect(JSON.stringify({ x: asPyFloat(3), y: asPyFloat(-0) })).toBe('{"x":3.0,"y":-0.0}');
    // JSON has no infinity; JSON.stringify's own answer stands.
    expect(JSON.stringify([asPyFloat(Number.POSITIVE_INFINITY)])).toBe("[null]");
  });

  it("carries the value it was given", () => {
    expect(asPyFloat(42).value).toBe(42);
  });
});

describe("pyJsonLoads", () => {
  it.each(golden.wire)("reads $raw as CPython reads it", ({ raw, canonical }) => {
    expect(pyJsonDumps(pyJsonLoads(raw))).toBe(canonical);
  });

  it("wraps only what a JavaScript number cannot say", () => {
    expect(pyJsonLoads('{"a": 1, "b": 1.5, "c": -0, "d": [true, null, "3.0"]}')).toStrictEqual({
      a: 1,
      b: 1.5,
      c: 0,
      d: [true, null, "3.0"],
    });
    expect(pyJsonLoads("1.0")).toStrictEqual(asPyFloat(1));
  });

  it("puts a large integer back onto a wire digit for digit", () => {
    const raw = '{"n":123456789012345678901234567890}';
    expect(JSON.stringify(pyJsonLoads(raw))).toBe(raw);
  });

  it("refuses what JSON.parse refuses", () => {
    expect(() => pyJsonLoads("{")).toThrow(SyntaxError);
  });
});

describe("floatRepr", () => {
  // repr() of the same float in CPython.
  it.each([
    [0, "0.0"],
    [-0, "-0.0"],
    [100, "100.0"],
    [1_700_000_000, "1700000000.0"],
    [123456.75, "123456.75"],
    [1e15, "1000000000000000.0"],
    [1e16, "1e+16"],
    [-1.5e300, "-1.5e+300"],
    [1e-5, "1e-05"],
  ])("writes %d as %s", (value, expected) => {
    expect(floatRepr(value)).toBe(expected);
  });
});
