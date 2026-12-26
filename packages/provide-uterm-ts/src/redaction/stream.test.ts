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
import { expectLinear, MOST_MS, taken } from "../testing/cpu-time.ts";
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

describe("defaultRedactionRules", () => {
  it("is the reference's rule set, pattern for pattern and marker for marker", () => {
    expect(defaultRedactionRules()).toStrictEqual(golden.default_rules);
  });

  it("hands out a fresh list, so one caller extending it cannot change another's", () => {
    const first = defaultRedactionRules();
    first.push({ pattern: "x", replacement: "y" });
    expect(defaultRedactionRules()).toHaveLength(golden.default_rules.length);
  });
});

describe("the default rules", () => {
  const { redact } = new StreamRedactor(defaultRedactionRules());

  it.each([
    "eyJ-",
    "eyJ-a.",
    "eyJ-eyJ-eyJ-.eyJ-",
    "-----BEGIN EC PRIVATE KEY-----\n", // pragma: allowlist secret
    "-----BEGIN ",
    "authorization: bearer ",
    "authorization:  ",
    "password=",
    "pwd:' ",
    "api_key=a-",
    "token=a-",
    "xoxb-1-1-", // pragma: allowlist secret
    "xoxb-1-",
    "ghp_a",
    "aws_secret_access_key = ",
  ])("take time by the length of a text of many %j, and no more", (again) => {
    expectLinear(redact, again);
  });

  it("read a long run after many beginnings a few times only", () => {
    expect(taken(redact, `${"eyJ-".repeat(40_000)}.eyJ${"a".repeat(160_000)}!`)).toBeLessThan(MOST_MS);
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
