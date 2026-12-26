//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { fingerprintFromOpensshBlob } from "./index.ts";

interface AuthGolden {
  payloads: Record<string, string>;
  blobs: Array<{ name: string; blob: number[]; ok: boolean; fingerprint?: string; error?: string }>;
  bad_blobs: Array<{ name: string; blob: number[]; ok: boolean; error?: string }>;
  fingerprint_prefix: string;
}

const golden = loadGolden<AuthGolden>("auth_golden.json");

describe("fingerprintFromOpensshBlob", () => {
  it.each(golden.blobs)("$name", (record) => {
    // The fingerprint is the whole basis of the match. Fingerprint the wrong
    // bytes and every key stops resolving; worse, two keys could collide into
    // one identity.
    expect(fingerprintFromOpensshBlob(Uint8Array.from(record.blob))).toBe(record.fingerprint);
  });

  it.each(golden.bad_blobs)("refuses $name", (record) => {
    expect(() => fingerprintFromOpensshBlob(Uint8Array.from(record.blob))).toThrow(record.error as string);
  });

  it("prints what ssh-keygen prints", () => {
    // Padded base64, or hex, or a different prefix, would all be a fingerprint
    // nobody can paste from `ssh-keygen -lf`.
    const record = golden.blobs.find((entry) => entry.name === "openssh text");
    expect(record?.fingerprint?.startsWith(golden.fingerprint_prefix)).toBe(true);
    expect(record?.fingerprint).not.toContain("=");
  });

  it("ignores the comment", () => {
    // The same key with two comments is the same key.
    const bare = golden.blobs.find((entry) => entry.name === "openssh text");
    const commented = golden.blobs.find((entry) => entry.name === "openssh text with a comment");
    expect(commented?.fingerprint).toBe(bare?.fingerprint);
  });

  it("ignores surrounding whitespace", () => {
    // Leading whitespace matters most: without the strip the key type no
    // longer starts the string, and the *text* gets fingerprinted instead of
    // the key — so the same key resolves to nothing.
    const bare = golden.blobs.find((entry) => entry.name === "openssh text");
    for (const name of ["openssh text with trailing space", "openssh text with leading space"]) {
      const spaced = golden.blobs.find((entry) => entry.name === name);
      expect(spaced?.fingerprint).toBe(bare?.fingerprint);
    }
  });

  it("gives the text and binary forms of one key the same fingerprint", () => {
    // A resolver is handed either, depending on the caller.
    const text = golden.blobs.find((entry) => entry.name === "openssh text");
    const binary = golden.blobs.find((entry) => entry.name === "binary wire format");
    expect(binary?.fingerprint).toBe(text?.fingerprint);
  });

  it("gives different keys different fingerprints", () => {
    const seen = golden.blobs
      .filter((entry) => ["openssh text", "rsa", "ecdsa", "security key"].includes(entry.name))
      .map((entry) => entry.fingerprint);
    expect(new Set(seen).size).toBe(seen.length);
  });

  it("accepts a string as well as bytes", () => {
    const record = golden.blobs.find((entry) => entry.name === "openssh text");
    expect(fingerprintFromOpensshBlob(`ssh-ed25519 ${golden.payloads.ed25519}`)).toBe(record?.fingerprint);
  });

  it("recognises every key-type prefix", () => {
    // A prefix it does not know is treated as raw wire bytes, and fingerprints
    // the *text* rather than the key.
    for (const name of ["openssh text", "rsa", "ecdsa", "security key"]) {
      const record = golden.blobs.find((entry) => entry.name === name);
      expect(record?.ok).toBe(true);
    }
  });
});
