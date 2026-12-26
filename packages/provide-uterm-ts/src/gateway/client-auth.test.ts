//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { AuthContext, ParsedKey } from "ssh2";
import ssh2 from "ssh2";
import { describe, expect, it } from "vitest";
import { ClientAuthentication, generateHostKey } from "./index.ts";

/** Some people, each with a key of their own. */
const keys = new Map(
  ["alice", "bob", "mallory"].map((name) => [name, ssh2.utils.parseKey(generateHostKey(name)) as ParsedKey]),
);

function keyOf(name: string): ParsedKey {
  return keys.get(name) as ParsedKey;
}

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

/** Whose key a client was admitted with. */
function nameOf(data: Uint8Array | undefined): string | null {
  return [...keys].find(([, key]) => data !== undefined && key.getPublicSSH().equals(data))?.[0] ?? null;
}

describe("who the gateway takes a client to be", () => {
  it.each([
    [["signed:alice"], "alice"],
    [["probe:bob", "signed:alice"], "alice"],
    [["signed:alice", "signed:bob"], "bob"],
    [["probe:alice"], null],
    [["badsig:alice"], null],
    [["password"], null],
    [["probe:alice", "password"], null],
    [["badsig:alice", "password"], null],
  ])("after %j is whoever signed", (requests, owner) => {
    const authentication = new ClientAuthentication({});
    for (const one of requests) {
      expect(authentication.accepts(request(one))).toBe(!one.startsWith("badsig"));
    }
    expect(nameOf(authentication.client.key?.data)).toBe(owner);
  });

  it.each([
    ["nothing", {}, true],
    ["passwords", { credentialsValidator: () => true }, false],
    ["keys", { publicKeyValidator: () => true }, false],
  ])("may be shown by other means where nothing is checked: %s is", (_checked, options, isIn) => {
    const authentication = new ClientAuthentication(options);
    expect(authentication.accepts(request("keyboard-interactive"))).toBe(isIn);
    expect(authentication.client).toEqual({});
  });

  it("is nobody after a signed key that the validator refuses", () => {
    const authentication = new ClientAuthentication({ publicKeyValidator: () => false });
    expect(authentication.accepts(request("signed:alice"))).toBe(false);
    expect(authentication.client).toEqual({});
  });

  it("refuses a signature that comes with nothing it could cover", () => {
    const context = { ...request("signed:alice"), blob: undefined };
    expect(new ClientAuthentication({}).accepts(context as unknown as AuthContext)).toBe(false);
  });

  it("refuses a signature by a key it cannot read", () => {
    const context = { ...request("signed:alice"), key: { algo: "ssh-ed25519", data: Buffer.from("junk") } };
    expect(new ClientAuthentication({}).accepts(context as unknown as AuthContext)).toBe(false);
  });
});
