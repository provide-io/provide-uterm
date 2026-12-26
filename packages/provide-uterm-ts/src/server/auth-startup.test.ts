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
/** Start one that is not in production, where one rule more holds, which is not about `[auth]` alone. */
const start = ({ host, auth }: Pick<Row, "host" | "auth">) =>
  bootstrapServer({ document: { environment: "dev", server: { host }, auth } });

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
  it("has every row", () => expect(rows).toHaveLength(423));

  it.each(rows)("$auth on $host", (row) => {
    if (row.error === null) {
      expect(() => start(row)).not.toThrow();
    } else {
      // What the schema refuses is said with where it stands.
      const complaint = row.error.startsWith("Value error, ") ? `auth: ${row.error}` : row.error;
      expect(() => start(row)).toThrow(new ServerBootstrapError(complaint));
    }
  });
});
