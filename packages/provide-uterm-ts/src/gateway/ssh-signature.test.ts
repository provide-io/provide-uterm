//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Whether an SSH client holds the key that it offers. */

import { createHash, generateKeyPairSync, type KeyObject, sign } from "node:crypto";
import ssh2, { type PublicKeyAuthContext } from "ssh2";
import { describe, expect, it } from "vitest";
import { must } from "../testing/golden.ts";
import { generateHostKey } from "./host-key.ts";
import { accept, isSignedByItsKey, type KeyProof, usesSha1 } from "./ssh-signature.ts";

const BLOB = Buffer.from("what the session signs");
const APPLICATION = "ssh:";

const wire = (...parts: (string | Uint8Array)[]) =>
  Buffer.concat(
    parts.flatMap((part) => {
      const size = Buffer.alloc(4);
      size.writeUInt32BE(Buffer.byteLength(part as string));
      return [size, Buffer.from(part as string)];
    }),
  );
const sha256 = (data: string | Uint8Array) => createHash("sha256").update(data).digest();

/** A positive number as SSH writes one. */
function mpint(number: Buffer): Buffer {
  const bare = Buffer.from(number.toString("hex").replace(/^(?:00)+/, ""), "hex");
  return (bare[0] ?? 0) >= 0x80 ? Buffer.concat([Buffer.from([0]), bare]) : bare;
}

interface Hardware {
  type: string;
  data: Buffer;
  /** What it signs, as the bytes of a signature. */
  sign(signed: Buffer): Buffer;
}

function ed25519(): Hardware {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const type = "sk-ssh-ed25519@openssh.com";
  const point = Buffer.from(publicKey.export({ format: "jwk" }).x as string, "base64url");
  return { type, data: wire(type, point, APPLICATION), sign: (signed) => sign(null, signed, privateKey) };
}

function ecdsa(): Hardware & { key: KeyObject } {
  const { publicKey, privateKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const type = "sk-ecdsa-sha2-nistp256@openssh.com";
  const { x, y } = publicKey.export({ format: "jwk" });
  const point = Buffer.concat([Buffer.from([4]), ...[x, y].map((one) => Buffer.from(one as string, "base64url"))]);
  return {
    type,
    key: privateKey,
    data: wire(type, "nistp256", point, APPLICATION),
    sign(signed) {
      const both = sign("sha256", signed, { key: privateKey, dsaEncoding: "ieee-p1363" });
      return wire(mpint(both.subarray(0, 32)), mpint(both.subarray(32)));
    },
  };
}

/** A request signed by a key in hardware, as `ssh2` hands it on. */
function proof(key: Hardware, { flags = 1, application = APPLICATION, blob = BLOB, tail = 5 } = {}): KeyProof {
  const end = Buffer.from([flags, 0, 0, 0, 7]);
  const made = key.sign(Buffer.concat([sha256(application), end, sha256(blob)]));
  return {
    key: { algo: key.type, data: key.data },
    blob: BLOB,
    signature: Buffer.concat([made, end.subarray(0, tail)]),
  } as KeyProof;
}

describe.each([
  ["Ed25519", ed25519],
  ["ECDSA", ecdsa],
])("a key in hardware, %s", (_kind, make) => {
  it("proves that somebody holds it, and touched it", () => {
    // Many, since the numbers of a signature may be shorter.
    for (let count = 0; count < 300; count += 1) {
      const key = make();
      expect(isSignedByItsKey(proof(key))).toBe(true);
    }
    const key = make();
    expect(isSignedByItsKey(proof(key, { flags: 5 }))).toBe(true);
    expect(isSignedByItsKey(proof(key, { flags: 0 }))).toBe(false);
    expect(isSignedByItsKey(proof(key, { flags: 4 }))).toBe(false);
  });

  it("proves nothing with what it signed for something else", () => {
    const key = make();
    expect(isSignedByItsKey(proof(key, { application: "ssh:other" }))).toBe(false);
    expect(isSignedByItsKey(proof(key, { blob: Buffer.from("another session") }))).toBe(false);
    expect(isSignedByItsKey({ ...proof(key), key: { algo: key.type, data: make().data } } as KeyProof)).toBe(false);
    expect(isSignedByItsKey(proof(key, { tail: 4 }))).toBe(false);
  });

  it("proves nothing with a signature that is none", () => {
    const key = make();
    for (const signature of ["", "\x01", "\x01\0\0\0\x07", "x".repeat(80)]) {
      expect(isSignedByItsKey({ ...proof(key), signature: Buffer.from(signature) } as KeyProof)).toBe(false);
    }
    for (const missing of ["signature", "blob"]) {
      expect(isSignedByItsKey({ ...proof(key), [missing]: undefined } as KeyProof)).toBe(false);
    }
    for (const data of [Buffer.alloc(0), wire(key.type), wire(key.type, "short", APPLICATION), Buffer.from("cut")]) {
      expect(isSignedByItsKey({ ...proof(key), key: { algo: key.type, data } } as KeyProof)).toBe(false);
    }
  });
});

it("a number too large for its curve proves nothing", () => {
  const key = ecdsa();
  const good = proof(key);
  const [end, long] = [Buffer.from([1, 0, 0, 0, 7]), Buffer.alloc(33, 0x7f)];
  expect(isSignedByItsKey({ ...good, signature: Buffer.concat([wire(long, "x"), end]) } as KeyProof)).toBe(false);
  expect(isSignedByItsKey({ ...good, signature: Buffer.concat([wire("x"), end]) } as KeyProof)).toBe(false);
  // Its own two numbers, and one more.
  const own = must(good.signature, "a signature").subarray(0, -5);
  expect(isSignedByItsKey({ ...good, signature: Buffer.concat([own, end]) } as KeyProof)).toBe(true);
  expect(isSignedByItsKey({ ...good, signature: Buffer.concat([own, wire("x"), end]) } as KeyProof)).toBe(false);
});

describe("a request to log in", () => {
  it.each([
    ["publickey", "ssh-rsa", "sha512", "rsa-sha2-512"],
    ["publickey", "ssh-rsa", "sha256", "rsa-sha2-256"],
    ["publickey", "ssh-rsa", undefined, "ssh-rsa"],
    ["publickey", "ssh-ed25519", undefined, "ssh-ed25519"],
    ["publickey", "ssh-ed25519", "sha512", "ssh-ed25519"],
    ["hostbased", "ssh-rsa", "sha512", "ssh-rsa"],
  ])("is answered with the algorithm it names: %s, %s, %s", (method, algo, hashAlgo, named) => {
    const answered: unknown[] = [];
    const data = Buffer.from("key");
    const context = {
      method,
      key: { algo, data },
      hashAlgo,
      // As the library does it.
      accept() {
        answered.push(this.key);
      },
    };
    accept(context as unknown as PublicKeyAuthContext);
    expect(answered).toEqual([{ algo: named, data }]);
  });
});

describe("a key in a file", () => {
  const parsed = (kind: "ed25519" | "rsa") =>
    ssh2.utils.parseKey(
      kind === "rsa" ? ssh2.utils.generateKeyPairSync("rsa", { bits: 2048 }).private : generateHostKey(),
    ) as ssh2.ParsedKey;
  const request = (key: ssh2.ParsedKey, hashAlgo?: string) =>
    ({
      key: { algo: key.type, data: key.getPublicSSH() },
      blob: BLOB,
      signature: key.sign(BLOB, hashAlgo),
      hashAlgo,
    }) as KeyProof;

  it("proves that somebody holds it", () => {
    const key = parsed("ed25519");
    expect(isSignedByItsKey(request(key))).toBe(true);
    expect(isSignedByItsKey({ ...request(key), blob: Buffer.from("another session") })).toBe(false);
    expect(isSignedByItsKey({ ...request(key), key: request(parsed("ed25519")).key })).toBe(false);
    expect(isSignedByItsKey({ ...request(key), key: { algo: "ssh-ed25519", data: Buffer.from("junk") } })).toBe(false);
    for (const missing of ["signature", "blob"]) {
      expect(isSignedByItsKey({ ...request(key), [missing]: undefined } as KeyProof)).toBe(false);
    }
  });

  it("signs with SHA-1 when it is RSA and says nothing else", () => {
    const key = parsed("rsa");
    expect([undefined, "sha256", "sha512"].map((hash) => usesSha1(request(key, hash)))).toEqual([true, false, false]);
    expect(isSignedByItsKey(request(key, "sha512"))).toBe(true);
    expect(usesSha1(request(parsed("ed25519")))).toBe(false);
  });
});
