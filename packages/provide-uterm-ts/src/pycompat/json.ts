//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * CPython-exact canonical JSON.
 *
 * `JSON.stringify` is close to `json.dumps` but not close enough where the
 * bytes are signed. It leaves DEL and non-ASCII characters bare, formats
 * exponents with one digit, and has no key-sorting option — and the identity
 * signature is an HMAC over exactly these bytes, so each of those is a
 * signature mismatch rather than a cosmetic difference.
 *
 * ## Ints and floats
 *
 * JavaScript has a single number type, so an integral value carries no trace
 * of whether it began life as a Python `int` or a Python `float`. A bare
 * integral number renders the way CPython renders an `int` (`1`, not `1.0`).
 * {@link pyJsonLoads} keeps the distinction for text off a wire, by wrapping
 * the literals a number cannot stand for in {@link PyFloat} and {@link PyInt};
 * code building a value marks its own floats with {@link asPyFloat}.
 */

/** Options for {@link pyJsonDumps}. */
export interface PyJsonDumpsOptions {
  /** Sort object keys. Defaults to `true`, matching the canonical payload. */
  sortKeys?: boolean;
  /** Escape non-ASCII as `\uXXXX`. Defaults to `true`, as CPython does. */
  ensureAscii?: boolean;
  /**
   * Item and key separators.
   *
   * Defaults to the compact `[",", ":"]` the canonical payload uses. Pass
   * CPython's own default `[", ", ": "]` when emulating a plain
   * `json.dumps(...)` call, which is what the recording stores measure their
   * byte sizes against.
   */
  separators?: readonly [string, string];
  /** Write `NaN` and `Infinity` for a float that is not finite, as CPython does by default. Defaults to `true`. */
  allowNan?: boolean;
}

/** CPython's short escapes, by code point. */
const SHORT_ESCAPES: Readonly<Record<number, string>> = {
  8: "\\b",
  9: "\\t",
  10: "\\n",
  12: "\\f",
  13: "\\r",
  34: '\\"',
  92: "\\\\",
};

/** Render one code unit as a lowercase `\uXXXX` escape. */
function unicodeEscape(codeUnit: number): string {
  return `\\u${codeUnit.toString(16).padStart(4, "0")}`;
}

/**
 * Encode a string the way `json.encoder.py_encode_basestring{,_ascii}` does.
 *
 * Under `ensureAscii` every code unit above 0x7e is escaped, which for an
 * astral character means the two surrogate halves — exactly what CPython
 * emits. DEL is escaped as well, which `JSON.stringify` does not do.
 */
function encodeString(value: string, ensureAscii: boolean): string {
  let out = '"';
  for (let i = 0; i < value.length; i += 1) {
    const codeUnit = value.charCodeAt(i);
    const short = SHORT_ESCAPES[codeUnit];
    if (short !== undefined) {
      out += short;
    } else if (codeUnit < 0x20) {
      out += unicodeEscape(codeUnit);
    } else if (codeUnit < 0x7f) {
      out += value[i];
    } else if (ensureAscii) {
      out += unicodeEscape(codeUnit);
    } else {
      out += value[i];
    }
  }
  return `${out}"`;
}

/**
 * Render a finite float the way CPython's `repr` does.
 *
 * Both runtimes produce the shortest round-tripping digits; they disagree on
 * when to switch to exponent notation and on how to format the exponent.
 * CPython uses fixed notation for exponents in `[-4, 16)`, pads the exponent
 * to two digits, and always leaves a point or an exponent on a float.
 */
export function floatRepr(value: number): string {
  const [mantissa, exponentText] = Math.abs(value).toExponential().split("e") as [string, string];
  const exponent = Number(exponentText);
  const digits = mantissa.replace(".", "");
  const sign = value < 0 || Object.is(value, -0) ? "-" : "";

  if (exponent >= -4 && exponent < 16) {
    if (exponent < 0) {
      return `${sign}0.${"0".repeat(-exponent - 1)}${digits}`;
    }
    const whole = digits.slice(0, exponent + 1).padEnd(exponent + 1, "0");
    return `${sign}${whole}.${digits.slice(exponent + 1) || "0"}`;
  }
  const exponentDigits = Math.abs(exponent).toString().padStart(2, "0");
  return `${sign}${mantissa}e${exponent < 0 ? "-" : "+"}${exponentDigits}`;
}

/** ES2025's `JSON.rawJSON`, which the configured `lib` does not declare yet. */
const { rawJSON } = JSON as unknown as { rawJSON: (text: string) => unknown };

/**
 * A number that is a Python `float`, whatever its value.
 *
 * JavaScript has one numeric type, so an integral float and an int are the
 * same value here and render the same way — `1700000000` either way, where
 * CPython writes `1700000000.0` for the float. Usually that is cosmetic. It is
 * not when the text is hashed: a record whose timestamp is a float renders
 * differently on the two runtimes, and the digests disagree.
 *
 * Wrapping a value marks it as one, so a serialiser that has to match CPython
 * byte for byte can.
 */
export class PyFloat {
  readonly value: number;

  constructor(value: number) {
    this.value = value;
  }

  /** Under `JSON.stringify` it is its literal, not an object holding one. */
  toJSON(): unknown {
    return Number.isFinite(this.value) ? rawJSON(floatRepr(this.value)) : this.value;
  }
}

/** A Python `int` a double cannot hold exactly, as its decimal text. */
export class PyInt {
  readonly text: string;

  constructor(text: string) {
    this.text = text;
  }

  /** Under `JSON.stringify` it is its literal, digit for digit. */
  toJSON(): unknown {
    return rawJSON(this.text);
  }
}

/**
 * Mark a number as a Python `float`.
 *
 * Named apart from `pyFloat`, which reads one out of a string.
 */
export function asPyFloat(value: number): PyFloat {
  return new PyFloat(value);
}

/** Render a number, choosing CPython's int or float rules by integrality. */
function encodeNumber(value: number): string {
  if (!Number.isFinite(value)) {
    throw new TypeError(`Object of type float is not JSON serializable: ${value}`);
  }
  if (!Number.isInteger(value)) {
    return floatRepr(value);
  }
  // `String(1e21)` is "1e+21", but CPython renders an int in full.
  return Number.isSafeInteger(value) ? String(value) : BigInt(value).toString();
}

/** The words `json.dumps` writes for a float JSON has no literal for, where it may. */
function encodeFloat(value: number, allowNan: boolean): string {
  if (Number.isFinite(value)) {
    return floatRepr(value);
  }
  if (!allowNan) {
    throw new TypeError(`Out of range float values are not JSON compliant: ${value}`);
  }
  if (Number.isNaN(value)) {
    return "NaN";
  }
  return value > 0 ? "Infinity" : "-Infinity";
}

/** Read one JSON number literal as `json.loads` does. */
function decodeNumber(value: number, source: string): number | PyFloat | PyInt {
  if (/[.eE]/.test(source)) {
    // A fractional value can only be a float, so it needs no marking.
    return Number.isInteger(value) || !Number.isFinite(value) ? new PyFloat(value) : value;
  }
  // The int `-0` is 0; only a float keeps the sign.
  return Number.isSafeInteger(value) ? value + 0 : new PyInt(source);
}

/**
 * Parse JSON keeping what `json.loads` keeps and `JSON.parse` drops.
 *
 * An integral or out-of-range float literal comes back as a {@link PyFloat}
 * and an int beyond 2**53 as a {@link PyInt}, so {@link pyJsonDumps} writes the
 * text CPython would. Everything else is as `JSON.parse` leaves it.
 *
 * @throws {SyntaxError} When `text` is not JSON.
 */
export function pyJsonLoads(text: string): unknown {
  const revive = (_key: string, value: unknown, context: { source: string }): unknown =>
    typeof value === "number" ? decodeNumber(value, context.source) : value;
  // The reviver's third argument is ES2025's; `lib` does not declare it yet.
  return JSON.parse(text, revive as (key: string, value: unknown) => unknown);
}

/** A UTF-16 unit's place in code point order: surrogates stand above U+FFFF. */
function unitRank(unit: number): number {
  return unit >= 0xd800 && unit <= 0xdfff ? unit + 0x10000 : unit;
}

/** Compare as CPython compares `str`, by code point rather than UTF-16 unit. */
function compareCodePoints(left: string, right: string): number {
  const shared = Math.min(left.length, right.length);
  for (let i = 0; i < shared; i += 1) {
    const difference = unitRank(left.charCodeAt(i)) - unitRank(right.charCodeAt(i));
    if (difference !== 0) {
      return difference;
    }
  }
  return left.length - right.length;
}

/** Serialise `value` to CPython-canonical JSON. */
export function pyJsonDumps(value: unknown, options: PyJsonDumpsOptions = {}): string {
  const sortKeys = options.sortKeys ?? true;
  const ensureAscii = options.ensureAscii ?? true;
  const [itemSeparator, keySeparator] = options.separators ?? [",", ":"];
  const allowNan = options.allowNan ?? true;

  const encode = (node: unknown): string => {
    if (node === null) {
      return "null";
    }
    if (typeof node === "boolean") {
      return node ? "true" : "false";
    }
    if (typeof node === "number") {
      return encodeNumber(node);
    }
    if (node instanceof PyFloat) {
      return encodeFloat(node.value, allowNan);
    }
    if (node instanceof PyInt) {
      return node.text;
    }
    if (typeof node === "string") {
      return encodeString(node, ensureAscii);
    }
    if (Array.isArray(node)) {
      return `[${node.map(encode).join(itemSeparator)}]`;
    }
    if (typeof node === "object") {
      const keys = Object.keys(node as Record<string, unknown>);
      if (sortKeys) {
        keys.sort(compareCodePoints);
      }
      const body = keys
        .map(
          (key) => `${encodeString(key, ensureAscii)}${keySeparator}${encode((node as Record<string, unknown>)[key])}`,
        )
        .join(itemSeparator);
      return `{${body}}`;
    }
    throw new TypeError(`Object of type ${typeof node} is not JSON serializable`);
  };

  return encode(value);
}
