//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden, must } from "../testing/golden.ts";
import { checkGateways, checkKeyMaxIdleDays, isGatewayId, loadGatewayKey, validateGatewayConfig } from "./gateways.ts";

const { gateway_ids, public_keys } = loadGolden<{
  gateway_ids: { id: string; valid: boolean }[];
  public_keys: { name: string; pem: string; error: string | null }[];
}>("gatewaypass_golden.json");

describe("a gateway", () => {
  it.each(gateway_ids)("may be named $id: $valid", ({ id, valid }) => expect(isGatewayId(id)).toBe(valid));

  it("has a key and nothing before it", () => {
    const pem = must(public_keys.find(({ error }) => error === null)?.pem, "a good key");
    expect(() => loadGatewayKey(`a note\n${pem}`)).toThrow("is not a public key in PEM");
  });

  it.each(public_keys)("has a key that is $name", ({ pem, error }) => {
    if (error === null) {
      expect(loadGatewayKey(pem).asymmetricKeyDetails).toEqual({ namedCurve: "prime256v1" });
    } else {
      expect(() => loadGatewayKey(pem)).toThrow(new Error(error));
    }
  });
});

describe("gateway configuration", () => {
  const public_key = must(public_keys.find(({ error }) => error === null)?.pem, "a good key");

  it("reports at most 80 characters of a bad gateway name", () => {
    const id = "x".repeat(81);
    expect(() => validateGatewayConfig({ id, public_key })).toThrow(
      new Error(
        `auth.gateways: an id is 1 to 63 of a-z, 0-9 and -, and does not begin with -; got: '${"x".repeat(80)}'`,
      ),
    );
  });

  it("identifies the misconfigured gateway without echoing the key", () => {
    expect(() => validateGatewayConfig({ id: "edge", public_key: "private" })).toThrow(
      new Error("auth.gateways: public_key of 'edge' is not a public key in PEM"),
    );
  });

  it("reports a duplicate name before checking for a duplicate key", () => {
    const gateway = { id: "edge", public_key };
    expect(() => checkGateways([gateway, gateway])).toThrow(new Error("auth.gateways: the id 'edge' is there twice"));
  });

  it("detects the same key with different line endings", () => {
    const other = { id: "west", public_key: public_key.replaceAll("\n", "\r\n") };
    expect(() => checkGateways([{ id: "east", public_key }, other])).toThrow(
      new Error("auth.gateways: 'east' and 'west' have the same public_key"),
    );
  });

  it.each([1, 365])("allows %i days of inactivity", (days) => {
    expect(() => checkKeyMaxIdleDays(days)).not.toThrow();
  });

  it.each([0, 366])("rejects %i days of inactivity", (days) => {
    expect(() => checkKeyMaxIdleDays(days)).toThrow(
      new Error(`auth.ssh_key_max_idle_days must be 1 to 365, got: ${days}`),
    );
  });
});
