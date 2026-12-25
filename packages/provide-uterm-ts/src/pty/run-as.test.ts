//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Whose authority a session gets, held to `security_platform_golden`. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { type PasswdLookup, PtyConnector, type ResolvedUser, UidMap, UidMapError } from "./index.ts";

interface Outcome {
  name: string;
  error: string | null;
  user: { uid: number; gid: number; name: string } | null;
}

interface PlatformGolden {
  passwd: Record<string, { uid: number; gid: number }>;
  uid_map: (Outcome & {
    arguments: { run_as?: string | number; run_as_uid?: number; run_as_gid?: number };
    allow_root: boolean;
  })[];
  pty_spawn: (Outcome & { config: Record<string, unknown> })[];
}

const golden = loadGolden<PlatformGolden>("security_platform_golden.json");

const entries = Object.entries(golden.passwd).map(([name, ids]) => ({
  name,
  ...ids,
  home: `/home/${name}`,
  shell: "/bin/sh",
}));

const passwd: PasswdLookup = {
  byName: (name) => entries.find((entry) => entry.name === name),
  byUid: (uid) => entries.find((entry) => entry.uid === uid),
};

/** Hold one resolution to what the reference recorded. */
function check(resolve: () => ResolvedUser | undefined, { error, user }: Outcome): void {
  if (error !== null) {
    expect(resolve).toThrow(new UidMapError(error));
    return;
  }
  const resolved = resolve();
  expect(resolved === undefined ? null : { uid: resolved.uid, gid: resolved.gid, name: resolved.name }).toEqual(user);
}

describe("the account a run-as resolves to", () => {
  it.each(golden.uid_map)("$name", (record) => {
    const { run_as: runAs, run_as_uid: runAsUid, run_as_gid: runAsGid } = record.arguments;
    const uidMap = new UidMap({ allowRoot: record.allow_root, passwd });
    check(() => uidMap.resolve("", { runAs, runAsUid, runAsGid }), record);
  });

  it("is refused for an id that is not whole", () => {
    const uidMap = new UidMap({ passwd });
    expect(() => uidMap.resolve("", { runAsUid: 1000.5 })).toThrow("got 1000.5");
  });
});

describe("the account a connector's child drops to", () => {
  const uidMap = new UidMap({ passwd });

  it.each(golden.pty_spawn)("$name", (record) => {
    check(() => new PtyConnector("s", "S", { command: "/bin/sh", ...record.config }).childUser(uidMap), record);
  });

  it("is the application user's own when no run-as is given", () => {
    const connector = new PtyConnector("s", "S", { command: "/bin/sh", username: "ada" });
    expect(connector.childUser(uidMap)?.uid).toBe(1000);
  });
});
