//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, it } from "vitest";
import { diagnosticCode } from "./error-code.ts";

it("reports only recognized error types and network codes", () => {
  for (const Type of [SyntaxError, TypeError, RangeError, Error]) {
    expect(diagnosticCode(Object.assign(new Type("private"), { name: "private", code: "private" }))).toBe(Type.name);
  }
  expect(diagnosticCode("private")).toBe("Error");
  expect(diagnosticCode(new Error())).toBe("Error");
  expect(diagnosticCode(Object.assign(new Error("private"), { code: "ETIMEDOUT" }))).toBe("ETIMEDOUT");
});
