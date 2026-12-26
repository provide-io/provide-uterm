//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { execFileSync, spawnSync } from "node:child_process";
import {
  chmodSync,
  closeSync,
  constants,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_PALETTE, upgradeTo256 } from "../ansi/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { keepPrivate, loadAns, loadPalette, loadTxt, secureCreate, secureOpenAppend } from "./index.ts";

/** What a file's mode is changed with, which for the file of another user fails. */
const chmod = vi.hoisted(() => vi.fn());
vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  return { ...fs, chmodSync: chmod.mockImplementation(fs.chmodSync) };
});

let workDir: string;

beforeEach(() => {
  workDir = mkdtempSync(join(tmpdir(), "uterm-file-io-"));
});

afterEach(() => {
  rmSync(workDir, { recursive: true, force: true });
});

/** The permission bits of a path, as an octal number. */
function mode(path: string): number {
  return statSync(path).mode & 0o777;
}

describe("secureCreate", () => {
  it("creates the file with owner-only permissions", () => {
    const target = join(workDir, "sink.log");
    closeSync(secureCreate(target));
    expect(mode(target)).toBe(0o600);
  });

  it("creates missing parent directories with owner-only permissions", () => {
    const target = join(workDir, "nested", "deep", "sink.log");
    closeSync(secureCreate(target));
    expect(mode(join(workDir, "nested", "deep"))).toBe(0o700);
  });

  it("re-tightens a pre-existing loose parent directory", () => {
    // mkdir's mode argument only applies on creation, so a directory that
    // already exists keeps its old bits unless they are re-applied.
    const parent = join(workDir, "loose");
    mkdirSync(parent, { mode: 0o755 });
    closeSync(secureCreate(join(parent, "sink.log")));
    expect(mode(parent)).toBe(0o700);
  });

  it("re-tightens a pre-existing loose file", () => {
    const target = join(workDir, "loose.log");
    writeFileSync(target, "", { mode: 0o644 });
    closeSync(secureCreate(target));
    expect(mode(target)).toBe(0o600);
  });

  it("appends rather than truncating", () => {
    const target = join(workDir, "sink.log");
    writeFileSync(target, "first\n");
    const fd = secureCreate(target);
    closeSync(fd);
    expect(readFileSync(target, "utf-8")).toBe("first\n");
  });

  it("refuses to follow a symlink at the target path", () => {
    const real = join(workDir, "real.log");
    const link = join(workDir, "link.log");
    writeFileSync(real, "");
    symlinkSync(real, link);
    // O_NOFOLLOW makes the open itself fail rather than writing through the
    // link, which is the whole point: a planted symlink cannot redirect a
    // recording sink onto another file.
    expect(() => secureCreate(link)).toThrow(expect.objectContaining({ code: "ELOOP" }));
  });

  it("refuses a directory target", () => {
    // The kernel rejects a write-open of a directory before the regular-file
    // guard is reached; CPython surfaces the same IsADirectoryError.
    const target = join(workDir, "adir");
    mkdirSync(target);
    expect(() => secureCreate(target)).toThrow(expect.objectContaining({ code: "EISDIR" }));
  });

  it("refuses a fifo with no reader without waiting for one", () => {
    // A plain write-only open of a fifo blocks until something reads it, so
    // one planted at a recording path would hang the server before the
    // regular-file check could refuse it. Opened in a child so that a
    // regression fails this test rather than hanging the suite.
    const target = join(workDir, "pipe.jsonl");
    execFileSync("mkfifo", [target]);
    const module = new URL("./file-io.ts", import.meta.url).href;
    const script = `
      const { secureCreate } = await import(${JSON.stringify(module)});
      try { secureCreate(${JSON.stringify(target)}); } catch (error) { console.log(error.code); }`;
    const child = spawnSync(process.execPath, ["--input-type=module", "-e", script], {
      encoding: "utf-8",
      timeout: 10_000,
    });
    expect({ signal: child.signal, stdout: child.stdout }).toStrictEqual({ signal: null, stdout: "ENXIO\n" });
  });

  it("refuses a fifo that has a reader", () => {
    const target = join(workDir, "pipe.jsonl");
    execFileSync("mkfifo", [target]);
    const reader = openSync(target, constants.O_RDONLY | constants.O_NONBLOCK);
    try {
      expect(() => secureCreate(target)).toThrow(`Refusing to open non-regular recording sink: ${target}`);
    } finally {
      closeSync(reader);
    }
  });

  it("honours a caller-supplied mode", () => {
    const target = join(workDir, "sink.log");
    closeSync(secureCreate(target, { mode: 0o640 }));
    expect(mode(target)).toBe(0o640);
  });
});

describe("secureOpenAppend", () => {
  it("returns a handle that appends", () => {
    const target = join(workDir, "sink.log");
    const first = secureOpenAppend(target);
    first.writeSync("one\n");
    first.close();
    const second = secureOpenAppend(target);
    second.writeSync("two\n");
    second.close();
    expect(readFileSync(target, "utf-8")).toBe("one\ntwo\n");
  });

  it("writes UTF-8", () => {
    const target = join(workDir, "sink.log");
    const handle = secureOpenAppend(target);
    handle.writeSync("你好\n");
    handle.close();
    expect(readFileSync(target, "utf-8")).toBe("你好\n");
  });

  it("creates the file with owner-only permissions", () => {
    const target = join(workDir, "sink.log");
    secureOpenAppend(target).close();
    expect(mode(target)).toBe(0o600);
  });
});

describe("keepPrivate", () => {
  it.each([
    [0o644, 0o600],
    [0o620, 0o600],
    [0o601, 0o600],
    [0o600, 0o600],
    [0o400, 0o400],
  ])("makes of %o a %o", (before, after) => {
    const target = join(workDir, "tokens");
    writeFileSync(target, "");
    chmodSync(target, before);
    keepPrivate(target);
    expect(mode(target)).toBe(after);
  });

  it("has nothing to do where there is no file", () => {
    keepPrivate(join(workDir, "none"));
    expect(readdirSync(workDir)).toEqual([]);
  });
});

describe("a file of somebody else that others may use", () => {
  it("stays as it is, and the log says so", () => {
    const { logger, events } = recording();
    const target = join(workDir, "tokens");
    writeFileSync(target, "");
    chmodSync(target, 0o644);
    const refused = () => {
      throw new Error("EPERM: operation not permitted");
    };
    chmod.mockImplementationOnce(refused).mockImplementationOnce(refused);
    keepPrivate(target, logger);
    expect(events("others_may_use_private_file")).toEqual([{ path: target, error: "EPERM: operation not permitted" }]);
    expect(() => keepPrivate(target)).not.toThrow();
    expect(mode(target)).toBe(0o644);
  });
});

describe("loadAns", () => {
  it("decodes as latin-1 by default, so every byte survives", () => {
    const target = join(workDir, "art.ans");
    writeFileSync(target, Buffer.from([0x41, 0xb0, 0xff]));
    expect(loadAns(target)).toBe("A\xb0\xff");
  });

  it("honours an explicit encoding", () => {
    const target = join(workDir, "art.ans");
    writeFileSync(target, Buffer.from("你好", "utf-8"));
    expect(loadAns(target, "utf-8")).toBe("你好");
  });
});

describe("loadTxt", () => {
  it("decodes as UTF-8 by default", () => {
    const target = join(workDir, "notes.txt");
    writeFileSync(target, "你好", "utf-8");
    expect(loadTxt(target)).toBe("你好");
  });

  // Expected values are provide.uterm.file_io.load_txt on the same bytes.
  it.each([
    ["a\r\nb\rc\n\r\n\r\rx", "a\nb\nc\n\n\n\nx"],
    ["\ufeffhi", "\ufeffhi"],
    ["\ufffd", "\ufffd"],
  ])("reads %j in text mode", (raw, expected) => {
    const target = join(workDir, "notes.txt");
    writeFileSync(target, raw, "utf-8");
    expect(loadTxt(target)).toBe(expected);
  });

  it("translates newlines under another encoding too", () => {
    const target = join(workDir, "notes.txt");
    writeFileSync(target, Buffer.from([0xe9, 0x0d, 0x0a]));
    expect(loadTxt(target, "latin1")).toBe("\xe9\n");
  });

  it.each([[[0xff]], [[0xed, 0xa0, 0x80]], [[0xc0, 0x80]], [[0x61, 0xe2, 0x82]]])(
    "refuses %j, on which the reference raises UnicodeDecodeError",
    (bytes) => {
      const target = join(workDir, "notes.txt");
      writeFileSync(target, Buffer.from(bytes));
      expect(() => loadTxt(target)).toThrow(`text file is not valid UTF-8: ${target}`);
      expect(() => loadTxt(target, "utf8")).toThrow("not valid UTF-8");
    },
  );
});

describe("loadPalette", () => {
  it("returns a copy of the default palette when no path is given", () => {
    const palette = loadPalette(null);
    expect(palette).toStrictEqual(DEFAULT_PALETTE);
    palette[0] = 99;
    expect(DEFAULT_PALETTE[0]).toBe(0);
  });

  it("loads a sixteen-entry palette", () => {
    const target = join(workDir, "palette.json");
    const values = Array.from({ length: 16 }, (_, i) => i * 16);
    writeFileSync(target, JSON.stringify(values));
    expect(loadPalette(target)).toStrictEqual(values);
  });

  it("rejects a palette that is not a list of sixteen", () => {
    const target = join(workDir, "palette.json");
    writeFileSync(target, JSON.stringify([1, 2, 3]));
    expect(() => loadPalette(target)).toThrow("palette map must be a JSON list of 16 integers");
    writeFileSync(target, JSON.stringify({ a: 1 }));
    expect(() => loadPalette(target)).toThrow("palette map must be a JSON list of 16 integers");
  });

  it("rejects a non-integer or out-of-range entry", () => {
    const target = join(workDir, "palette.json");
    const base = Array.from({ length: 16 }, () => 0);
    for (const bad of [1.5, -1, 256, "1", null]) {
      writeFileSync(target, JSON.stringify([bad, ...base.slice(1)]));
      expect(() => loadPalette(target)).toThrow("palette map values must be integers in 0..255");
    }
  });

  const recorded = loadGolden<{
    palette: Array<{ name: string; text: string; palette: number[] | null; error: string | null; sgr: string | null }>;
  }>("fileio_golden.json").palette;

  it.each(recorded)("reads $name as the reference does", ({ text, palette, error, sgr }) => {
    // The literal decides: true is the integer 1, and 1.0 and 1e0 are none.
    const target = join(workDir, "palette.json");
    writeFileSync(target, text);
    if (palette === null) {
      expect(() => loadPalette(target)).toThrow(error as string);
      return;
    }
    const loaded = loadPalette(target);
    expect(loaded).toStrictEqual(palette);
    expect(upgradeTo256("\x1b[30m\x1b[31m", loaded)).toBe(sgr);
  });

  it("replays both accepted and refused files", () => {
    expect(recorded).toHaveLength(19);
    expect(new Set(recorded.map((record) => record.palette === null)).size).toBe(2);
  });

  it("accepts the range boundaries", () => {
    const target = join(workDir, "palette.json");
    const values = [0, 255, ...Array.from({ length: 14 }, () => 128)];
    writeFileSync(target, JSON.stringify(values));
    expect(loadPalette(target)).toStrictEqual(values);
  });
});
