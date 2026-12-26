//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { execFileSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { open } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { errnoName, isPrivateDirectory, makePrivateDirectory, readPrivateFile, writePrivateFile } from "./files.ts";
import { MAX_RECORD_BYTES } from "./record.ts";

vi.mock("node:fs/promises", async (original) => {
  const fs = await original<typeof import("node:fs/promises")>();
  return { ...fs, open: vi.fn(fs.open) };
});

let home: string;
beforeEach(() => {
  home = mkdtempSync(join(tmpdir(), "u-"));
});
afterEach(() => {
  vi.restoreAllMocks();
  chmodSync(home, 0o700);
  rmSync(home, { recursive: true });
});

const mode = (path: string) => statSync(path).mode & 0o777;
/** Have the next file that is opened fail at `what`, or say something else. */
async function whose(what: "stat" | "read" | "sync", says: () => Promise<unknown>) {
  const { open: real } = await vi.importActual<typeof import("node:fs/promises")>("node:fs/promises");
  vi.mocked(open).mockImplementationOnce(async (...asked) => {
    const file = await real(...asked);
    Object.assign(file, { [what]: says });
    return file;
  });
}
const fails = (code: string) => () => Promise.reject(Object.assign(new Error("no"), { code }));

describe("reading a file", () => {
  it("gives what is in it", async () => {
    const content = "x".repeat(300_000);
    writeFileSync(join(home, "one"), content);
    expect(Buffer.from(await readPrivateFile(join(home, "one"))).toString()).toBe(content);
  });

  it("takes as much as there may be", async () => {
    writeFileSync(join(home, "one"), Buffer.alloc(MAX_RECORD_BYTES));
    expect(await readPrivateFile(join(home, "one"))).toHaveLength(MAX_RECORD_BYTES);
    writeFileSync(join(home, "one"), Buffer.alloc(MAX_RECORD_BYTES + 1));
    await expect(readPrivateFile(join(home, "one"))).rejects.toThrow("too large");
  });

  it("takes no more when it grows meanwhile", async () => {
    writeFileSync(join(home, "one"), Buffer.alloc(MAX_RECORD_BYTES + 1));
    await whose("stat", async () => ({ ...statSync(home), isFile: () => true, size: 1 }));
    await expect(readPrivateFile(join(home, "one"))).rejects.toThrow("too large");
  });

  it("follows no link, and waits for no pipe", async () => {
    writeFileSync(join(home, "one"), "");
    symlinkSync(join(home, "one"), join(home, "link"));
    execFileSync("mkfifo", [join(home, "pipe")]);
    await expect(readPrivateFile(join(home, "link"))).rejects.toThrow("cannot open: ELOOP");
    await expect(readPrivateFile(join(home, "pipe"))).rejects.toThrow("not a regular file");
    await expect(readPrivateFile(home)).rejects.toThrow("not a regular file");
    await expect(readPrivateFile(join(home, "none"))).rejects.toThrow("cannot open: ENOENT");
  });

  it("takes none of another user, and none where there are no users", async () => {
    writeFileSync(join(home, "one"), "");
    vi.spyOn(process, "geteuid").mockReturnValue(4_000_000);
    await expect(readPrivateFile(join(home, "one"))).rejects.toThrow("owned by another user");
    vi.spyOn(process, "geteuid").mockReturnValue(undefined as never);
    await expect(readPrivateFile(join(home, "one"))).rejects.toThrow("owned by another user");
  });

  it.each(["stat", "read"] as const)("says that it cannot %s it", async (what) => {
    writeFileSync(join(home, "one"), "x");
    await whose(what, fails("EIO"));
    await expect(readPrivateFile(join(home, "one"))).rejects.toThrow(new Error(`cannot ${what}: EIO`));
  });
});

describe("writing a file", () => {
  it("replaces the old one, for its owner alone", async () => {
    writeFileSync(join(home, "one"), "older and longer", { mode: 0o644 });
    await writePrivateFile(home, "one", Buffer.from("new"));
    expect(readFileSync(join(home, "one"), "utf-8")).toBe("new");
    expect(mode(join(home, "one"))).toBe(0o600);
    expect(readdirSync(home)).toEqual(["one"]);
  });

  it("leaves the old one when it fails, and nothing of the new", async () => {
    writeFileSync(join(home, "one"), "old");
    await whose("sync", fails("ENOSPC"));
    await expect(writePrivateFile(home, "one", Buffer.from("new"))).rejects.toMatchObject({ code: "ENOSPC" });
    expect(readFileSync(join(home, "one"), "utf-8")).toBe("old");
    expect(readdirSync(home)).toEqual(["one"]);
  });

  it("is content where a directory cannot be synced", async () => {
    vi.mocked(open).mockImplementationOnce(
      (await vi.importActual<typeof import("node:fs/promises")>("node:fs/promises")).open,
    );
    await whose("sync", fails("EINVAL"));
    await writePrivateFile(home, "one", Buffer.from("new"));
    expect(readFileSync(join(home, "one"), "utf-8")).toBe("new");
  });
});

describe("a private directory", () => {
  it("is made, whatever the umask", () => {
    const umask = process.umask(0o277);
    try {
      makePrivateDirectory(join(home, "state"));
    } finally {
      process.umask(umask);
    }
    expect(mode(join(home, "state"))).toBe(0o700);
    expect(isPrivateDirectory(join(home, "state"))).toBe(true);
    makePrivateDirectory(join(home, "state"));
  });

  it("is none that others may use, and is not changed then", () => {
    mkdirSync(join(home, "state"));
    chmodSync(join(home, "state"), 0o1750);
    const why = `${join(home, "state")}: mode 1750, not 0700`;
    expect(() => makePrivateDirectory(join(home, "state"))).toThrow(new Error(why));
    chmodSync(join(home, "state"), 0o50);
    expect(() => isPrivateDirectory(join(home, "state"))).toThrow(new Error("mode 0050, not 0700"));
    chmodSync(join(home, "state"), 0o700);
  });

  it("is no file, no link and nobody else's", () => {
    const why = "not a directory this user owns";
    writeFileSync(join(home, "file"), "");
    symlinkSync(home, join(home, "link"));
    expect(() => isPrivateDirectory(join(home, "file"))).toThrow(why);
    expect(() => isPrivateDirectory(join(home, "link"))).toThrow(why);
    vi.spyOn(process, "geteuid").mockReturnValue(4_000_000);
    expect(() => isPrivateDirectory(home)).toThrow(why);
  });

  it("may be missing, but not out of sight", () => {
    expect(isPrivateDirectory(join(home, "none"))).toBe(false);
    writeFileSync(join(home, "file"), "");
    expect(() => isPrivateDirectory(join(home, "file", "x"))).toThrow(new Error("cannot stat: ENOTDIR"));
    expect(() => makePrivateDirectory(join(home, "none", "x"))).toThrow("ENOENT");
  });

  it("is not a link to nowhere", () => {
    symlinkSync(join(home, "none"), join(home, "link"));
    expect(() => makePrivateDirectory(join(home, "link"))).toThrow("not a directory this user owns");
  });
});

it("names an error by its code, or by what it says", () => {
  expect(errnoName(Object.assign(new Error("no"), { code: "EIO" }))).toBe("EIO");
  expect(errnoName(new Error("no"))).toBe("no");
});
