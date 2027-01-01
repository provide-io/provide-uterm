//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { type BigIntStats, lstatSync, opendirSync, renameSync, unlinkSync } from "node:fs";
import { createConnection } from "node:net";
import { basename, dirname, join } from "node:path";

export function ownerPath(path: string): string {
  return `${path}.uterm-v1-${process.pid}-${randomUUID().replaceAll("-", "")}`;
}

function same(path: string, original: BigIntStats) {
  const entry = lstatSync(path, { bigint: true, throwIfNoEntry: false });
  return entry?.dev === original.dev && entry.ino === original.ino;
}

export function removeSame(path: string, original: BigIntStats) {
  if (same(path, original)) unlinkSync(path);
}

function absent(pid: number) {
  if (pid > 2147483647) return false;
  try {
    process.kill(pid, 0);
    return false;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ESRCH";
  }
}

async function refused(path: string) {
  const probe = createConnection(path);
  const timer = setTimeout(() => probe.destroy(new Error("socket busy")), 150);
  try {
    await once(probe, "connect");
    return false;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ECONNREFUSED";
  } finally {
    clearTimeout(timer);
    probe.destroy();
  }
}

/** The hard link pins the inode. Moving its unique name elects one recovering worker. */
export async function recover(path: string) {
  const original = lstatSync(path, { bigint: true, throwIfNoEntry: false });
  if (!original?.isSocket() || Number(original.uid) !== process.geteuid?.() || (original.mode & 0o7777n) !== 0o600n)
    return;
  const prefix = `${basename(path)}.uterm-v1-`;
  const dir = opendirSync(dirname(path));
  try {
    for (let item = dir.readSync(); item; item = dir.readSync()) {
      if (!item.name.startsWith(prefix)) continue;
      const match = /^([1-9][0-9]{0,9})-[0-9a-f]{32}$/.exec(item.name.slice(prefix.length));
      const marker = join(dirname(path), item.name);
      if (!match || !same(marker, original) || !absent(Number(match[1]))) continue;
      if (!(await refused(path))) return;
      const claim = ownerPath(path);
      renameSync(marker, claim);
      if (same(claim, original)) {
        removeSame(`${path}.u`, original);
        removeSame(path, original);
        removeSame(claim, original);
      }
      return;
    }
  } finally {
    dir.closeSync();
  }
}
