//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, test } from "vitest";
import { StreamRedactor } from "../redaction/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { outputRules } from "./output-policy.ts";

test("shared output policy corpus", () => {
  const corpus = loadGolden<{
    sample: string;
    default: string;
    answers: { answer: { rules?: unknown }; text?: string }[];
  }>("output_policy.json");
  for (const { answer, text } of corpus.answers) {
    const rules = outputRules(answer.rules);
    expect(new StreamRedactor(rules).redact(corpus.sample)).toBe(text ?? corpus.default);
  }
});
