//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where a client reaches the server. */

import { randomBytes } from "node:crypto";
import { describe, expect, it } from "vitest";
import { coerceServerConfig } from "../serverconfig/index.ts";
import { testGateway } from "../testing/gateway.ts";
import { loadGolden } from "../testing/golden.ts";
import { built, HEADER_AUTH } from "../testing/sharing.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { type AppServices, settingsOf } from "./feature.ts";
import { movedTo, publicBaseUrl } from "./public-url.ts";

const base = (server: Record<string, unknown>, headers: Record<string, string> = {}) => {
  const request = new Request("http://192.0.2.7/api/tunnels", { headers });
  const app = { config: coerceServerConfig({ server }) } as unknown as AppServices;
  return publicBaseUrl(app, { request, url: new URL(request.url) });
};

describe("the base of the links", () => {
  it("is what the configuration says", () => {
    const server = { public_base_url: "https://terminals.example/x//", host: "192.0.2.1", port: 9 };
    expect(base(server, { host: "elsewhere.example" })).toBe("https://terminals.example/x");
  });

  it("is where the caller asked, when nobody knew the port", () => {
    const unknown = { public_base_url: "", host: "192.0.2.1", port: 0 };
    expect(base(unknown, { host: "Box.example:8080" })).toBe("http://box.example:8080");
    for (const host of ["me@evil.example", "evil.example/x", "a b", "evil.example?x", "evil.example#x"]) {
      expect([host, base(unknown, { host })]).toEqual([host, "http://192.0.2.7"]);
    }
    expect(base(unknown)).toBe("http://192.0.2.7");
  });
});

describe("the address of a server", () => {
  const { addresses } = loadGolden<{
    addresses: { name: string; server: Record<string, unknown>; public_base_url: string; written_out: boolean }[];
  }>("configloader_golden.json");
  const auth = {
    ...HEADER_AUTH.auth,
    trusted_proxy_ips: ["192.0.2.1"],
    worker_bearer_token: randomBytes(32).toString("hex"),
  };

  it.each(addresses)("follows from where it listens, unless it is written out: $name", (row) => {
    const { app } = built(() => bootstrapServer({ document: { auth, server: row.server } }));
    expect(settingsOf<{ public_base_url: string }>(app, "server").public_base_url).toBe(row.public_base_url);
    const withGateway = { ...auth, gateways: [testGateway().config] };
    let complaint = "";
    try {
      bootstrapServer({ document: { auth: withGateway, server: row.server } });
    } catch (error) {
      complaint = (error as Error).message;
    }
    // Refused for that, or, where others can reach it, for what is asked next.
    expect(complaint).toMatch(row.written_out ? /^($|auth\.gateways on a non-loopback bind needs)/ : /written out/);
  });

  it("is not known before its port is", () => {
    const { app } = built(() => bootstrapServer({ document: { auth, server: { port: 0 } } }));
    expect(settingsOf<{ public_base_url: string }>(app, "server").public_base_url).toBe("");
  });
});

describe("a server that is told to bind another address", () => {
  it("is reached there, by the scheme it had", () => {
    expect(movedTo({ title: "x" }, { port: 9 })).toEqual({
      title: "x",
      port: 9,
      public_base_url: "http://127.0.0.1:9",
    });
    expect(movedTo({ port: 9, public_base_url: "https://a.example" }, { host: "::1" })).toEqual({
      host: "::1",
      port: 9,
      public_base_url: "https://[::1]:9",
    });
    expect(movedTo({ public_base_url: "http://a.example" }, { port: 0 })).toEqual({ port: 0, public_base_url: "" });
  });

  it("is where it was when it is told nothing", () => {
    expect(movedTo({ public_base_url: "https://a.example" }, {})).toEqual({ public_base_url: "https://a.example" });
  });
});
