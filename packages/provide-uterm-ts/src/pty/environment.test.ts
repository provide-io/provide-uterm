//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { childEnvironment } from "./index.ts";

interface Row {
  name: string;
  server: Record<string, string>;
  pam: Record<string, string>;
  user: { home: string; shell: string; name: string } | null;
  configured: Record<string, string>;
  capture_socket: string | null;
  capture_library: string | null;
  platform: string;
  child: Record<string, string>;
}

const { environments } = loadGolden<{ environments: Row[] }>("ptyconnector_golden.json");

describe("what a session's program gets of the server's environment", () => {
  it("has every row", () => {
    expect(environments).toHaveLength(12);
  });

  it.each(environments)("$name", (row) => {
    expect(
      childEnvironment(row.server, {
        pam: row.pam,
        user: row.user ?? undefined,
        configured: row.configured,
        captureSocket: row.capture_socket ?? undefined,
        captureLibrary: row.capture_library ?? undefined,
        platform: row.platform,
      }),
    ).toEqual(row.child);
  });

  it("is little of it, for a session that says nothing", () => {
    expect(childEnvironment({ PATH: "/bin", LANG: undefined, HOME: "/srv", UTERM_WORKER_BEARER_TOKEN: "x" })).toEqual({
      PATH: "/bin",
      HOME: "/srv",
    });
  });
});
