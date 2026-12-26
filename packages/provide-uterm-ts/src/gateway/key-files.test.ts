//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The two keys of an SSH gateway. */

import { generateKeyPairSync } from "node:crypto";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import ssh2 from "ssh2";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { loadGatewayKey } from "../serverconfig/gateways.ts";
import { scratch } from "../testing/live-gateway.ts";
import { createKeys, HOST_KEY_FILE, loadKeys, PASS_KEY_FILE } from "./key-files.ts";

const PASSPHRASE = "a passphrase of a test"; // pragma: allowlist secret

const pem = (curve: string) =>
  generateKeyPairSync("ec", { namedCurve: curve }).privateKey.export({ type: "pkcs8", format: "pem" }).toString();

/** A directory with both keys, one of them replaced. */
function withFile(name: string, content: string): string {
  const directory = scratch();
  createKeys(directory);
  writeFileSync(join(directory, name), content);
  return directory;
}

describe("the keys of a gateway", () => {
  it("are read as they were made, and by nobody else", () => {
    const directory = join(scratch(), "a", "office");
    const made = createKeys(directory);
    expect(statSync(directory).mode & 0o777).toBe(0o700);
    expect(statSync(dirname(directory)).mode & 0o777).toBe(0o700);
    expect(readdirSync(directory).sort()).toEqual([PASS_KEY_FILE, HOST_KEY_FILE]);
    expect(readdirSync(directory).map((name) => statSync(join(directory, name)).mode & 0o777)).toEqual([0o600, 0o600]);
    const { passKey, ...read } = loadKeys(directory);
    expect(made).toMatchObject(read);
    // The server takes the one, an SSH client knows the other.
    expect(loadGatewayKey(read.publicPem).asymmetricKeyDetails?.namedCurve).toBe("prime256v1");
    expect(passKey.equals(made.passKey)).toBe(true);
    const host = ssh2.utils.parseKey(read.hostKeyLine) as ssh2.ParsedKey;
    expect(host.type).toBe("ssh-ed25519");
    expect(host.getPublicSSH()).toEqual((ssh2.utils.parseKey(read.hostKey) as ssh2.ParsedKey).getPublicSSH());
    // A comment would tell whoever sees the key where it is from.
    expect((ssh2.utils.parseKey(read.hostKey) as ssh2.ParsedKey).comment).toBe("");
    expect(read.hostKeyFingerprint).toMatch(/^SHA256:[^=]{43}$/);
  });

  it("are no two gateways' own", () => {
    const [one, other] = [createKeys(scratch()), createKeys(scratch())];
    expect(one.publicPem).not.toBe(other.publicPem);
    expect(one.hostKeyLine).not.toBe(other.hostKeyLine);
  });

  it.each([PASS_KEY_FILE, HOST_KEY_FILE])("overwrite nothing: %s", (there) => {
    const directory = scratch();
    writeFileSync(join(directory, there), "mine");
    expect(() => createKeys(directory)).toThrow(
      expect.objectContaining({ code: "EEXIST", path: join(directory, there) }),
    );
    expect(readdirSync(directory)).toEqual([there]);
    expect(readFileSync(join(directory, there), "utf8")).toBe("mine");
  });

  it("are not written through a link", () => {
    const [directory, elsewhere] = [scratch(), join(scratch(), "x")];
    symlinkSync(elsewhere, join(directory, PASS_KEY_FILE));
    expect(() => createKeys(directory)).toThrow("EEXIST");
    expect(existsSync(elsewhere)).toBe(false);
  });

  it.each([PASS_KEY_FILE, HOST_KEY_FILE])("are not used when others can read them: %s", (name) => {
    for (const mode of [0o640, 0o604, 0o610]) {
      const directory = scratch();
      createKeys(directory);
      const path = join(directory, name);
      chmodSync(path, mode);
      expect(() => loadKeys(directory)).toThrow(`${path} can be read by others: chmod 600 ${path}`);
    }
  });

  it("are used on Windows, where the mode of a file says nothing of who can read it", () => {
    const directory = scratch();
    createKeys(directory);
    chmodSync(join(directory, PASS_KEY_FILE), 0o644);
    const platform = vi.spyOn(process, "platform", "get").mockReturnValue("win32");
    onTestFinished(() => platform.mockRestore());
    expect(loadKeys(directory).publicPem).toContain("PUBLIC KEY");
  });

  it("are not held open, read or refused", () => {
    const directory = scratch();
    createKeys(directory);
    // Many times, since others may open one or two meanwhile.
    const left = (what: () => void) => {
      const before = readdirSync("/dev/fd").length;
      for (let times = 0; times < 50; times += 1) {
        what();
      }
      return readdirSync("/dev/fd").length - before;
    };
    expect(left(() => loadKeys(directory))).toBeLessThan(50);
    chmodSync(join(directory, PASS_KEY_FILE), 0o644);
    expect(left(() => expect(() => loadKeys(directory)).toThrow("can be read by others"))).toBeLessThan(50);
  });

  it.each([
    [PASS_KEY_FILE, "nothing", "holds no private key without a passphrase"],
    [
      PASS_KEY_FILE,
      generateKeyPairSync("ec", {
        namedCurve: "prime256v1",
        privateKeyEncoding: { type: "pkcs8", format: "pem", cipher: "aes-256-cbc", passphrase: PASSPHRASE },
        publicKeyEncoding: { type: "spki", format: "pem" },
      }).privateKey,
      "holds no private key without a passphrase",
    ],
    [PASS_KEY_FILE, pem("secp384r1"), "must hold a P-256 key"],
    [
      PASS_KEY_FILE,
      generateKeyPairSync("ed25519").privateKey.export({ type: "pkcs8", format: "pem" }).toString(),
      "must hold a P-256 key",
    ],
    [HOST_KEY_FILE, "nothing", "holds no OpenSSH private key without a passphrase"],
    [
      HOST_KEY_FILE,
      ssh2.utils.generateKeyPairSync("ed25519", { cipher: "aes256-ctr", passphrase: PASSPHRASE, rounds: 1 }).private,
      "holds no OpenSSH private key without a passphrase",
    ],
    [
      HOST_KEY_FILE,
      ssh2.utils.generateKeyPairSync("ed25519").public,
      "holds no OpenSSH private key without a passphrase",
    ],
    [HOST_KEY_FILE, ssh2.utils.generateKeyPairSync("ecdsa", { bits: 256 }).private, "must hold an Ed25519 key"],
  ])("have to be such keys: %s", (name, content, said) => {
    const directory = withFile(name, content);
    expect(() => loadKeys(directory)).toThrow(`${join(directory, name)} ${said}`);
  });

  it("are files of a size that a key has", () => {
    const directory = withFile(PASS_KEY_FILE, "x".repeat(64 * 1024));
    const path = join(directory, PASS_KEY_FILE);
    expect(() => loadKeys(directory)).toThrow("holds no private key");
    writeFileSync(path, "x".repeat(64 * 1024 + 1));
    expect(() => loadKeys(directory)).toThrow(`${path} is too large for a key`);
    const other = scratch();
    mkdirSync(join(other, PASS_KEY_FILE));
    expect(() => loadKeys(other)).toThrow(`${join(other, PASS_KEY_FILE)} is not a file`);
    expect(() => loadKeys(join(other, "missing"))).toThrow("ENOENT");
  });
});
