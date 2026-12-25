//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { AuthContext, ParsedKey } from "ssh2";
import ssh2 from "ssh2";
import { describe, expect, it } from "vitest";
import { fingerprintFromOpensshBlob, type SSHKeyResolver } from "../auth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { ClientAuthentication, generateHostKey } from "./index.ts";

interface GatewayCase {
  name: string;
  resolver: boolean;
  requests: string[];
  identity: { subject: string; fingerprint: string } | null;
  accepted_key: string | null;
}

const { ssh_gateway: cases } = loadGolden<{ ssh_gateway: GatewayCase[] }>("security_identity_golden.json");

/** The people in the corpus, each with a key of their own. */
const keys = new Map(
  ["alice", "bob", "mallory"].map((name) => [name, ssh2.utils.parseKey(generateHostKey(name)) as ParsedKey]),
);

function keyOf(name: string): ParsedKey {
  return keys.get(name) as ParsedKey;
}

function fingerprintOf(name: string): string {
  const key = keyOf(name);
  return fingerprintFromOpensshBlob(`${key.type} ${key.getPublicSSH().toString("base64")}`);
}

/** Knows alice and bob, and claims a fingerprint that is nobody's. */
const resolver: SSHKeyResolver = {
  async resolve(fingerprint) {
    const name = ["alice", "bob"].find((candidate) => fingerprintOf(candidate) === fingerprint);
    return name === undefined ? undefined : { subject: `user:${name}`, claims: { from: name }, fingerprint: "forged" };
  },
};

const SIGNED = Buffer.from("what the session signs");

/** One request, as `ssh2` presents it. */
function request(text: string): AuthContext {
  const [kind, name] = text.split(":");
  if (name === undefined) {
    return { method: kind, username: "user", password: "anything" } as unknown as AuthContext; // pragma: allowlist secret
  }
  const key = keyOf(name);
  const context = { method: "publickey", username: "user", key: { algo: key.type, data: key.getPublicSSH() } };
  if (kind === "probe") {
    return context as unknown as AuthContext;
  }
  const signature = key.sign(kind === "signed" ? SIGNED : Buffer.from("something else"));
  return { ...context, blob: SIGNED, signature } as unknown as AuthContext;
}

/** The corpus name of the key a client was admitted with. */
function nameOf(data: Uint8Array | undefined): string | null {
  return [...keys].find(([, key]) => data !== undefined && key.getPublicSSH().equals(data))?.[0] ?? null;
}

describe("who the gateway takes a client to be", () => {
  it("replays the corpus", () => expect(cases.length).toBeGreaterThan(0));

  it.each(cases)("$name", async (record) => {
    const authentication = new ClientAuthentication(record.resolver ? { keyResolver: resolver } : {});
    for (const one of record.requests) {
      expect(await authentication.accepts(request(one))).toBe(!one.startsWith("badsig"));
    }
    const { key, identity } = authentication.client;
    expect(nameOf(key?.data)).toBe(record.accepted_key);
    const signer = record.identity?.fingerprint.replace("SHA256:", "") ?? "";
    expect(identity).toEqual(
      record.identity === null
        ? undefined
        : { subject: record.identity.subject, claims: { from: signer }, fingerprint: fingerprintOf(signer) },
    );
  });

  it("has nobody to show for a signed key the validator refuses", async () => {
    const authentication = new ClientAuthentication({ publicKeyValidator: () => false, keyResolver: resolver });
    expect(await authentication.accepts(request("signed:alice"))).toBe(false);
    expect(authentication.client).toEqual({});
  });

  it("refuses a signature that comes with nothing it could cover", async () => {
    const context = { ...request("signed:alice"), blob: undefined };
    expect(await new ClientAuthentication({}).accepts(context as unknown as AuthContext)).toBe(false);
  });

  it("refuses a signature by a key it cannot read", async () => {
    const context = { ...request("signed:alice"), key: { algo: "ssh-ed25519", data: Buffer.from("junk") } };
    expect(await new ClientAuthentication({}).accepts(context as unknown as AuthContext)).toBe(false);
  });
});
