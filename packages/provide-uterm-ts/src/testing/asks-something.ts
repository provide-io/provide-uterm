//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A table without rows is no test, and vitest says nothing of one.
 *
 * Most tables here are a part of a corpus. One that was generated without that
 * part, or a filter that lets nothing through, would leave a file green that
 * asked nothing. That each test asserts something is `requireAssertions`, in
 * the configuration.
 */

import { describe, it } from "vitest";

type Each = (cases: readonly unknown[], ...rest: unknown[]) => unknown;

for (const api of [it, describe] as unknown as { each: Each }[]) {
  const each = api.each;
  api.each = function (this: unknown, cases, ...rest) {
    if (cases.length === 0) {
      throw new Error("a table without rows asks nothing");
    }
    return each.call(this, cases, ...rest);
  };
}
