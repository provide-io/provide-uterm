//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a value of any type becomes in a field, or that it is refused. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { coerceServerConfig, validateServerConfig } from "./index.ts";

interface Row {
  section: string;
  field: string;
  value: unknown;
  accepted: boolean;
  becomes: unknown;
}

const { field_values: rows } = loadGolden<{ field_values: Row[] }>("configloader_golden.json");

describe("the value of a configuration field", () => {
  it("has every row", () => expect(rows).toHaveLength(302));

  it.each(rows)("$section.$field = $value", ({ section, field, value, accepted, becomes }) => {
    const listed = section === "sessions";
    const document = { [section]: listed ? [{ session_id: "s1", [field]: value }] : { [field]: value } };
    const errors = validateServerConfig(document);
    expect(errors.length === 0, JSON.stringify(errors)).toBe(accepted);
    if (accepted) {
      const loaded = coerceServerConfig(document)[section] as Record<string, unknown>;
      expect((listed ? (loaded as unknown as Record<string, unknown>[])[0] : loaded)?.[field]).toEqual(becomes);
    }
  });
});
