//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  cleanName,
  isPlainText,
  MAX_KEY_LINE_BYTES,
  MAX_KEY_NAME_CHARS,
  MAX_RSA_BITS,
  MIN_RSA_BITS,
  parsePublicKey,
  SshKeyTextError,
  withoutControls,
} from "./index.ts";

const { limits, lines, names, broken_name } = loadGolden<{
  limits: Record<string, number>;
  lines: {
    name: string;
    line?: string;
    /** Of a line too long to write out. */
    head?: string;
    repeat?: string;
    times?: number;
    tail?: string;
    key_type?: string;
    text?: string;
    fingerprint?: string;
    refused?: string;
    message?: string;
  }[];
  names: { text: string; name: string | null; shown: string }[];
  broken_name: { json: string; name: string | null };
}>("sshkeys_golden.json");

/** What came of a line, as a row of the corpus says it. */
function read(line: string): Record<string, unknown> {
  try {
    const { keyType: key_type, text, fingerprint } = parsePublicKey(line);
    return { key_type, text, fingerprint };
  } catch (error) {
    if (!(error instanceof SshKeyTextError)) {
      throw error;
    }
    return { refused: error.reason, message: error.message };
  }
}

describe("the line of a key", () => {
  it.each(lines)("is read: $name", ({ line, head = "", repeat = "", times = 0, tail = "", name: _name, ...wanted }) => {
    expect(read(line ?? head + repeat.repeat(times) + tail)).toEqual(wanted);
  });

  it("is judged in no time, however the space in it stands", () => {
    // Quadratic patterns would take seconds over it.
    const space = " ".repeat(MAX_KEY_LINE_BYTES - 2);
    expect(read(`a${space}b`)).toMatchObject({ refused: "type" });
    expect(cleanName(`a${" ".repeat(1_000_000)}b`)).toBeUndefined();
  });

  it("goes by the numbers of the other ports", () => {
    expect({
      max_line_bytes: MAX_KEY_LINE_BYTES,
      min_rsa_bits: MIN_RSA_BITS,
      max_rsa_bits: MAX_RSA_BITS,
      max_name_chars: MAX_KEY_NAME_CHARS,
    }).toEqual(limits);
  });
});

describe("the name of a key", () => {
  it.each(names)("$text", ({ text, name, shown }) => {
    expect(cleanName(text) ?? null).toBe(name);
    expect(withoutControls(text)).toBe(shown);
  });

  it("is none with half a character in it", () => {
    expect(cleanName(JSON.parse(broken_name.json)) ?? null).toBe(broken_name.name);
  });

  it("may be as long as is said, and has no space around it", () => {
    expect([isPlainText("ab", 2), isPlainText("abc", 2), isPlainText(" a", 2), isPlainText("a ", 2)]).toEqual([
      true,
      false,
      false,
      false,
    ]);
  });
});
