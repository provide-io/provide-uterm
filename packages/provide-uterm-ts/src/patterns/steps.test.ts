//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { parsePattern } from "./parser.ts";
import { CostlyPatternError, checkSteps } from "./steps.ts";

/** What the reference says of some that no corpus has: whether they may take too long. */
const COSTLY: readonly (readonly [pattern: string, isCostly: boolean])[] = [
  // A local flag matters both when looking ahead to a group and when
  // stepping into it. Disjoint upper/lower runs overlap only under /i.
  ["a+(?i:A+)X", true],
  ["(?i:a+)A+X", true],
  ["a+(A+)X", false],
  // A case-sensitive capture stops the first run before the next uppercase run.
  ["a+(A)A+X", false],
  ["(a+)A+X", false],
  ["[a-é]*[é-ü]", false],
  ["[à-ü]*:x", false],
  ["(a)?(?(1)b)", false],
  ["(a)?.*(?(1)b*).*x", true],
  ["(?m)^(ab)\\1", false],
  ["(?m)^(a)\\1", false],
  ["^(a+)\\1x", false],
  ["(?m)^(a+)\\1x", true],
  ["0+\\d*+\\B", true],
  ["(²+(?a:[^\\w]+)$)", true],
  ["d*^]{12}", false],
  ["(b|(?(1)b))+", true],
  ["(?m)^b{,}[\\w]+\\W", false],
  ["(?i)^((²{5,}❯*)*)", true],
  ["\\w*(?>)xb*w", true],
  ["(?m)^()* *\\1", false],
  ["(?m)^(a)* *\\1", false],
  ["(?m)^}?((ab)*^)[^i]", false],
  ["(}+)?#a*\\1", true],
  ["(>K*(?(1))❯{9})", false],
  ["\\w*+k+k", false],
  ["(()*+){1}", true],
  ["((}){,1}]){11}", false],
  ["(|)++z", false],
  ["(])*z{12}", false],
  ["()+0*A", true],
  ["(I?){3}", false],
  ["()*]{9}", true],
  ["((){12}){2}", false],
  ["(?ms)^S*.?❯0,}c", false],
  ["w*\\S._{9}", true],
  ["(?m)\\Aİ+\\D{12}", false],
  ["\\As+s+s", false],
];

describe("counting the steps of a search", () => {
  it.each(COSTLY)("judges %j as the reference does: %s", (pattern, isCostly) => {
    const check = () => checkSteps(parsePattern(pattern));
    if (isCostly) {
      expect(check).toThrow(new CostlyPatternError("may take too long"));
    } else {
      expect(check).not.toThrow();
    }
  });
});
