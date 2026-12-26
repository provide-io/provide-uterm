//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The redactor a recording runs through when `redact_sensitive` is on.
 *
 * Every expected value comes from `stream_redaction_golden.json`, which
 * `gen_stream_redaction_golden.py` records off the reference's own
 * `StreamRedactor(default_rules())`.
 */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { defaultRedactionRules, type RedactionRule, StreamRedactor } from "./index.ts";

interface Case {
  input: string;
  output: string;
}

interface StreamRedactionGolden {
  default_rules: RedactionRule[];
  default: Case[];
  custom_rules: RedactionRule[];
  custom: Case[];
  uniform_rules: RedactionRule[];
  uniform: Case[];
  empty: Case[];
}

const golden = loadGolden<StreamRedactionGolden>("stream_redaction_golden.json");

/** The rule for private keys that every implementation gets, which the corpus may not have yet. */
const PRIVATE_KEY = [
  "-----BEGIN (?:RSA |DSA |EC |OPENSSH |PGP )?PRIVATE KEY-----",
  String.raw`(?:[\s\S]*?`,
  "-----END (?:RSA |DSA |EC |OPENSSH |PGP )?PRIVATE KEY-----",
  String.raw`|[\s\S]*)`,
].join("");

describe("defaultRedactionRules", () => {
  it("is the reference's rule set, pattern for pattern and marker for marker", () => {
    const theirs = golden.default_rules.map((rule) =>
      rule.replacement === "[PRIVATE_KEY_REDACTED]" ? { ...rule, pattern: PRIVATE_KEY } : rule,
    );
    expect(defaultRedactionRules()).toStrictEqual(theirs);
  });

  it("hands out a fresh list, so one caller extending it cannot change another's", () => {
    const first = defaultRedactionRules();
    first.push({ pattern: "x", replacement: "y" });
    expect(defaultRedactionRules()).toHaveLength(golden.default_rules.length);
  });
});

describe("the rule for private keys", () => {
  const { redact } = new StreamRedactor(defaultRedactionRules());
  const BEGIN = "-----BEGIN EC PRIVATE KEY-----"; // pragma: allowlist secret
  const END = "-----END EC PRIVATE KEY-----";
  const MARKER = "[PRIVATE_KEY_REDACTED]";

  it.each([
    ["one that is cut off", `a ${BEGIN}\nMIIB\nAAAB`, `a ${MARKER}`],
    ["one with a line end last", `a ${BEGIN}\nMIIB\n`, `a ${MARKER}`],
    ["only its beginning", BEGIN, MARKER],
    ["one with nothing in it", `${BEGIN}${END}.`, `${MARKER}.`],
    [
      "two, and what is between and after them",
      `${BEGIN}\nA\n${END}\nb\n${BEGIN}\nC\n${END}\nd`,
      `${MARKER}\nb\n${MARKER}\nd`,
    ],
    ["one, and one that is cut off", `${BEGIN}\nA\n${END}\nb\n${BEGIN}\nC`, `${MARKER}\nb\n${MARKER}`],
    ["the end of one alone", `A\n${END}`, `A\n${END}`],
  ])("takes out %s", (_name, text, output) => {
    expect(redact(text)).toBe(output);
  });

  it("takes time by the length of the text, and no more", () => {
    /** The least of a few, which is the one that nothing else got in the way of. */
    const taken = (length: number): number => {
      const text = BEGIN.repeat(length / BEGIN.length);
      const times = Array.from({ length: 5 }, () => {
        const before = performance.now();
        redact(text);
        return performance.now() - before;
      });
      return Math.min(...times);
    };
    taken(8_000_000);
    const once = taken(8_000_000);
    expect(taken(16_000_000)).toBeLessThan(3 * once + 5);
    expect(once).toBeLessThan(1_000);
  });
});

describe("StreamRedactor", () => {
  it.each(golden.default)("redacts %j as the reference does with the default rules", ({ input, output }) => {
    expect(new StreamRedactor(defaultRedactionRules()).redact(input)).toBe(output);
  });

  it.each(golden.custom)("picks the replacement of the rule that owns the match in %j", ({ input, output }) => {
    expect(new StreamRedactor(golden.custom_rules).redact(input)).toBe(output);
  });

  it.each(golden.uniform)("uses the one shared replacement for %j", ({ input, output }) => {
    expect(new StreamRedactor(golden.uniform_rules).redact(input)).toBe(output);
  });

  it.each(golden.empty)("leaves %j alone with no rules", ({ input, output }) => {
    expect(new StreamRedactor([]).redact(input)).toBe(output);
    expect(new StreamRedactor().redact(input)).toBe(output);
  });

  it("treats text that looks like a missing rule as text", () => {
    // Neither an absent rule list nor a real one may smuggle in an
    // alternative of its own.
    expect(new StreamRedactor().redact("undefined")).toBe("undefined");
    expect(new StreamRedactor([{ pattern: "x" }]).redact("Stryker was here")).toBe("Stryker was here");
  });

  it("defaults a rule's replacement to the reference's marker", () => {
    expect(new StreamRedactor([{ pattern: "secret" }]).redact("a secret")).toBe("a [REDACTED]");
  });

  it("skips a rule that will not compile, as the reference skips an re.error", () => {
    const redactor = new StreamRedactor([{ pattern: "(unclosed" }, { pattern: "secret", replacement: "<S>" }]);
    expect(redactor.redact("(unclosed secret")).toBe("(unclosed <S>");
  });

  it("is the identity when every rule fails to compile", () => {
    expect(new StreamRedactor([{ pattern: "[" }]).redact("[ text")).toBe("[ text");
  });

  it("can be called repeatedly without one call's position leaking into the next", () => {
    const redactor = new StreamRedactor([{ pattern: "a" }]);
    expect(redactor.redact("a")).toBe("[REDACTED]");
    expect(redactor.redact("a")).toBe("[REDACTED]");
  });

  it("is usable detached from its instance, as a recorder's redactor is", () => {
    const { redact } = new StreamRedactor([{ pattern: "a", replacement: "b" }]);
    expect(redact("aa")).toBe("bb");
  });
});
