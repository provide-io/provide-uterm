//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which `[auth]` settings a server starts with, and what it says of the others. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { bootstrapServer, ServerBootstrapError } from "./bootstrap.ts";

interface Row {
  host: string;
  auth: Record<string, unknown> & { mode: string };
  error: string | null;
}

const { auth_startup: rows } = loadGolden<{ auth_startup: Row[] }>("security_identity_golden.json");
const start = ({ host, auth }: Pick<Row, "host" | "auth">) => bootstrapServer({ document: { server: { host }, auth } });

/** A mode the reference has and this server does not serve. */
const unservedMode = ({ auth }: Row) => ["header", "api_key", "webhook"].includes(auth.mode);
/** Settings of a feature this server does not have, that stop it for that reason alone. */
const unservedSetting = ({ auth, error }: Row) =>
  auth.identity_provider !== undefined ||
  (error === null && (auth.jwt_jwks_url !== undefined || auth.jwt_algorithms !== undefined));

const elsewhere = rows.filter(unservedMode);
const unserved = rows.filter((row) => !unservedMode(row) && unservedSetting(row));
const served = rows.filter((row) => !unservedMode(row) && !unservedSetting(row));

describe("an auth mode this server does not serve", () => {
  it.each(["api_key", "webhook", "header"])("is never jwt: %j", (mode) => {
    // Everything jwt mode needs is there, so a server that fell back to it would start.
    for (const options of [
      { document: { auth: { ...JWT_AUTH, mode } } },
      { document: { auth: JWT_AUTH }, authMode: mode },
    ]) {
      expect(() => bootstrapServer(options)).toThrow(
        new ServerBootstrapError(
          "auth.mode: the TypeScript server does not implement this value: it serves dev_token, jwt",
        ),
      );
    }
  });
});

describe("an auth mode there is none of", () => {
  it.each(["", " ", "unheard-of", "jwt2", "JWT,api_key"])("is never jwt: %j", (mode) => {
    const read = mode.trim().toLowerCase();
    for (const options of [
      { document: { auth: { ...JWT_AUTH, mode } } },
      { document: { auth: JWT_AUTH }, authMode: mode },
    ]) {
      expect(() => bootstrapServer(options)).toThrow(
        new ServerBootstrapError(
          `auth.mode must be one of 'dev_token', 'jwt', 'header', 'api_key', 'webhook'; got: '${read}'`, // pragma: allowlist secret
        ),
      );
    }
  });
});

describe("the auth settings a server starts with", () => {
  it("has every row", () => {
    expect([rows.length, served.length, unserved.length, elsewhere.length]).toEqual([423, 202, 82, 139]);
  });

  it.each(served)("$auth on $host", (row) => {
    if (row.error === null) {
      expect(() => start(row)).not.toThrow();
    } else {
      expect(() => start(row)).toThrow(new ServerBootstrapError(row.error));
      expect(() => start(row)).toThrow(ServerBootstrapError);
    }
  });

  it.each(unserved)("not a feature this server lacks: $auth on $host", (row) => {
    expect(() => start(row)).toThrow(ServerBootstrapError);
    expect(() => start(row)).toThrow(
      /^auth(: Value error, requiring a signed IdP response|\.(jwt_algorithms|jwt_jwks_url|identity_provider): the TypeScript server does not implement)/,
    );
  });

  it.each(elsewhere)("not another mode: $auth on $host", (row) => {
    // Taken for `jwt`, it would let in whoever holds a token of the configured key.
    expect(() => start(row)).toThrow(ServerBootstrapError);
    expect(() => start(row)).toThrow(
      /^auth(: Value error|\.mode: the TypeScript server does not implement this value: it serves dev_token, jwt)/m,
    );
  });
});
