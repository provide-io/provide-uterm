//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a process has once and a thread cannot change: its umask, and where its
 * home is. Stryker runs every test in threads, and mutates nothing when one of
 * them fails before it has, so here a thread has them for itself.
 */

import { vi } from "vitest";

let umask = 0o022;

process.umask = (mask?: number | string) => {
  const before = umask;
  umask = mask === undefined ? before : Number(mask);
  return before;
};

vi.mock("node:os", async (original) => {
  const os = await original<typeof import("node:os")>();
  const homedir = () => process.env.HOME ?? os.homedir();
  return { ...os, default: { ...os, homedir }, homedir };
});
