//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The proxy setting, beyond the values `configschema_golden.json` has. */

import { describe, expect, it } from "vitest";
import {
  addressesInHost,
  EgressBlockedError,
  egressProxyUrlComplaint,
  maskEgressProxyUrl,
  validateWebhookUrl,
  WebhookUrlError,
} from "./index.ts";

const FIELD = "security.egress_proxy_url";
const MALFORMED = `${FIELD} must be http(s)://host:port with a valid port`;

describe("a proxy setting", () => {
  it.each([
    // An address in brackets that is not one, or not all in them.
    ["http://[::1:3128", MALFORMED],
    ["http://[::1]x:3128", MALFORMED],
    ["http://a[b]:3128", MALFORMED],
    ["http://[proxy]:3128", MALFORMED],
    ["http://[127.0.0.1]:3128", MALFORMED],
    ["http://proxy.example:1:2", MALFORMED],
    ["http://proxy.example:+5", MALFORMED],
    ["http://proxy.example:5+", MALFORMED],
    ["http://proxy.example:65536", MALFORMED],
    ["http://proxy.example:65535", undefined],
    ["http://proxy.example:0", `${FIELD} must include a port between 1 and 65535`],
    ["http://proxy.example:", `${FIELD} must include a port between 1 and 65535`],
    ["//proxy.example:3128", `${FIELD} must use http or https`],
    ["ahttp://proxy.example:3128", `${FIELD} must use http or https`],
    ["httpsx://proxy.example:3128", `${FIELD} must use http or https`],
    ["proxy.example:3128", `${FIELD} must use http or https`],
    ["http:/proxy.example:3128", `${FIELD} must include a host`],
    ["http://:3128", `${FIELD} must include a host`],
    ["http://a@b@proxy.example:3128", `${FIELD} must include a host`],
    ["http://@proxy.example:3128", undefined],
    ["HTTPS://Proxy.Example:3128/", undefined],
    ["http://proxy.example:3128/x", `${FIELD} must not have a path, a query or a fragment`],
    ["http://proxy.example:3128?", `${FIELD} must not have a path, a query or a fragment`],
    ["http://proxy.example:3128/#", `${FIELD} must not have a path, a query or a fragment`],
    ["http://proxy.example:3128\n", `${FIELD} must not contain spaces, control characters or backslashes`],
    ["http://[fe80::1%eth0]:3128", undefined],
    ["http://127.1:3128", `${FIELD} host is not allowed`],
    ["http://[::ffff:169.254.169.254]:3128", `${FIELD} host is not allowed`],
  ])("%j: %s", (value, complaint) => {
    expect(egressProxyUrlComplaint(value)).toBe(complaint);
  });

  it("is shown without what stands before its last @", () => {
    expect(maskEgressProxyUrl("http://proxy.example:3128")).toBe("http://proxy.example:3128");
    expect(maskEgressProxyUrl("http://u:p@q@proxy.example:3128")).toBe("http://***@proxy.example:3128"); // pragma: allowlist secret
    expect(maskEgressProxyUrl("a:b://u:p@proxy.example:3128")).toBe("a:b://***@proxy.example:3128"); // pragma: allowlist secret
    // As it is even where the credentials are not what a URL may have.
    expect(maskEgressProxyUrl("http://u:p\nq@proxy.example:3128")).toBe("http://***@proxy.example:3128"); // pragma: allowlist secret
  });
});

describe("a host that a proxy is to resolve", () => {
  it.each([
    ["LocalHost.", ["127.0.0.1", "::1"]],
    ["a.localhost", ["127.0.0.1", "::1"]],
    ["10.0.0.1.", ["10.0.0.1"]],
    ["hook.example.", []],
    // Only a last label can make it an address.
    ["1.0x2.example", []],
  ])("%s has the addresses %j in it", (host, addresses) => {
    expect(addressesInHost(host)).toEqual(addresses);
  });

  it.each([
    "127.1",
    "0x7f000001",
    "a.0x",
    "metadata.google.internal.",
    "hook.example..",
    "%31.example",
    "é.example",
    "",
  ])("%j could be read as something else", (host) => {
    expect(() => addressesInHost(host)).toThrow(new EgressBlockedError("host is not allowed"));
  });

  it("is refused as a webhook when it could be", async () => {
    // A public address, for whoever reads it as one.
    const register = () =>
      validateWebhookUrl("https://134744072/hook", { egressProxyUrl: "http://proxy.example:3128" });
    await expect(register()).rejects.toThrow(WebhookUrlError);
    await expect(register()).rejects.toThrow(/not allowed/);
  });
});
