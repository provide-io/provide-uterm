//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The shapes of DER that make a base64 text a public key, and those that do not. */

import { describe, expect, it } from "vitest";
import { isPublicKeyText } from "./public-key.ts";

/** One DER element. */
const der = (tag: number, ...content: number[]): number[] => [tag, content.length, ...content];
const base64 = (bytes: readonly number[]): string => Buffer.from(bytes).toString("base64");

const INTEGER = der(0x02, 1);
const BITS = der(0x03, 0, 1);
const ALGORITHM = der(0x30, ...der(0x06, 42), ...der(0x05));
/** A number of 300 bytes, which takes two more to say. */
const LARGE = [0x02, 0x82, 1, 44, ...Array<number>(300).fill(1)];
const KEY = der(0x30, ...ALGORITHM, ...BITS);

describe("a base64 text", () => {
  it.each([
    ["a key and its algorithm", KEY],
    ["the two numbers of an RSA key", der(0x30, ...INTEGER, ...INTEGER)],
    ["a certificate", der(0x30, ...der(0x30), ...ALGORITHM, ...BITS)],
    ["two large numbers", [0x30, 0x82, 2, 96, ...LARGE, ...LARGE]],
    ["a length of more than one byte", [0x30, 0x82, 0, KEY.length - 2, ...KEY.slice(2)]],
  ])("is a public key when it spells %s", (_name, bytes) => {
    const text = base64(bytes);
    expect(isPublicKeyText(text)).toBe(true);
    expect(isPublicKeyText(` ${text.slice(0, 5)}\x1c\n${text.slice(5)}\t`)).toBe(true);
    expect(isPublicKeyText(`${text}====`)).toBe(true);
    expect(isPublicKeyText(Buffer.from(bytes).toString("base64url"))).toBe(true);
    expect(isPublicKeyText(`${text}.`)).toBe(false);
    expect(isPublicKeyText(`=${text}`)).toBe(false);
  });

  it.each([
    ["nothing", []],
    ["a tag alone", [0x30]],
    ["an empty sequence", der(0x30)],
    ["a sequence longer than the text", [0x30, KEY.length - 1, ...KEY.slice(2)]],
    ["a length that is cut off", [0x30, 0x84, 0]],
    ["a key and something after it", [...KEY, ...der(0x05)]],
    ["a key in something else", [0x31, ...KEY.slice(1)]],
    ["one number", der(0x30, ...INTEGER)],
    ["three numbers", der(0x30, ...INTEGER, ...INTEGER, ...INTEGER)],
    ["a private key", der(0x30, ...INTEGER, ...ALGORITHM, ...der(0x04, 1))],
    ["bits alone", der(0x30, ...BITS)],
    ["an algorithm without bits", der(0x30, ...ALGORITHM)],
    ["bits before the algorithm", der(0x30, ...BITS, ...ALGORITHM)],
    ["an algorithm without a name", der(0x30, ...der(0x30, ...INTEGER), ...BITS)],
    ["an algorithm that starts with something else", der(0x30, ...der(0x30, ...der(0x05), ...der(0x06, 42)), ...BITS)],
    ["an empty algorithm", der(0x30, ...der(0x30), ...BITS)],
    ["a certificate without the name of its algorithm", der(0x30, ...ALGORITHM, ...der(0x30), ...BITS)],
  ])("is none when it spells %s", (_name, bytes) => {
    expect(isPublicKeyText(base64(bytes))).toBe(false);
  });

  it("is none when it is a digit more than any bytes", () => {
    const text = base64(der(0x30, ...ALGORITHM, ...der(0x03, 0, 1, 2, 3)));
    expect(text).toMatch(/^[^=]{20}$/);
    expect(isPublicKeyText(text)).toBe(true);
    expect(isPublicKeyText(`${text}A`)).toBe(false);
  });

  it("is none when its length is left open", () => {
    // 0x80 announces no length, and is not one of 128 bytes.
    const content = [...ALGORITHM, ...der(0x03, ...Array<number>(119).fill(1))];
    expect(content).toHaveLength(128);
    expect(isPublicKeyText(base64([0x30, 0x81, 128, ...content]))).toBe(true);
    expect(isPublicKeyText(base64([0x30, 0x80, ...content]))).toBe(false);
  });
});
