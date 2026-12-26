//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { isGatewayId, loadGatewayKey } from "./gateways.ts";

const { gateway_ids, public_keys } = loadGolden<{
  gateway_ids: { id: string; valid: boolean }[];
  public_keys: { name: string; pem: string; error: string | null }[];
}>("gatewaypass_golden.json");

describe("a gateway", () => {
  it.each(gateway_ids)("may be named $id: $valid", ({ id, valid }) => expect(isGatewayId(id)).toBe(valid));

  it.each(public_keys)("has a key that is $name", ({ pem, error }) => {
    if (error === null) {
      expect(loadGatewayKey(pem).asymmetricKeyDetails).toEqual({ namedCurve: "prime256v1" });
    } else {
      expect(() => loadGatewayKey(pem)).toThrow(new Error(error));
    }
  });
});
