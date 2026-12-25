//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { createHmac } from "node:crypto";
import { describe, expect, it } from "vitest";
import { KnownHosts } from "./known-hosts.ts";

/** A key of a kind, as its bytes. Nothing here signs with one. */
function key(type: string, secret: string): Buffer {
  const name = Buffer.from(type);
  const length = Buffer.alloc(4);
  length.writeUInt32BE(name.length);
  return Buffer.concat([length, name, Buffer.from(secret)]);
}

const ONE = key("ssh-ed25519", "one");
const OTHER = key("ssh-ed25519", "other");
const RSA = key("ssh-rsa", "rsa");
const line = (names: string, blob: Buffer = ONE, type = "ssh-ed25519") => `${names} ${type} ${blob.toString("base64")}`;
const hashed = (name: string) => {
  const salt = Buffer.from("0123456789abcdefghij");
  return `|1|${salt.toString("base64")}|${createHmac("sha1", salt).update(name).digest("base64")}`;
};

/** What is wrong with `ONE` for a host, going by one line. */
const complaint = (names: string, host: string, port = 22) => new KnownHosts(line(names)).complaint(host, port, ONE);
const UNKNOWN = /^no key is known for /;

describe("a host whose key is known", () => {
  it.each([
    ["box.example", "box.example", 22],
    ["box.example", "BOX.example", 22],
    ["Box.Example", "box.example", 22],
    ["a.example,box.example", "box.example", 22],
    ["*.example", "box.example", 22],
    ["*", "box.example", 22],
    ["b*x*e", "box.example", 22],
    ["box.exampl?", "box.example", 22],
    ["box.example**", "box.example", 22],
    ["*.example,!other.example", "box.example", 22],
    ["[box.example]:2222", "box.example", 2222],
    ["[box.example]", "box.example", 22],
    ["[*.example]:2222", "box.example", 2222],
    [hashed("box.example"), "box.example", 22],
    [hashed("[box.example]:2222"), "box.example", 2222],
  ])("%s vouches for %s on %d", (names, host, port) => {
    expect(complaint(names, host, port)).toBeUndefined();
  });

  it.each([
    ["box.example", "other.example", 22],
    ["box.example", "box.example", 2222],
    ["[box.example]:2222", "box.example", 22],
    ["*.example,!box.example", "box.example", 22],
    ["!box.example", "box.example", 22],
    ["!box.example", "other.example", 22],
    ["box.exampl?", "box.exampl", 22],
    ["box", "box.example", 22],
    ["*.example", "box.example.org", 22],
    ["box.example?", "box.example", 22],
    [hashed("box.example"), "other.example", 22],
    [hashed("box.example"), "box.example", 2222],
  ])("%s says nothing of %s on %d", (names, host, port) => {
    expect(complaint(names, host, port)).toMatch(UNKNOWN);
  });

  it("is asked for the kinds of key that can be checked", () => {
    const known = new KnownHosts([line("box"), line("box", RSA, "ssh-rsa"), line("other", OTHER)].join("\n"));
    expect(known.typesFor("box", 22)).toEqual(["ssh-ed25519", "ssh-rsa"]);
    expect(known.typesFor("nobody", 22)).toEqual([]);
  });

  it("may have several keys, and has to show one of them", () => {
    const known = new KnownHosts([line("box", OTHER), line("box")].join("\n"));
    expect(known.complaint("box", 22, ONE)).toBeUndefined();
    expect(known.complaint("box", 22, RSA)).toMatch(/^ssh-rsa SHA256:[\w+/]+ is not the key known for box port 22$/);
  });
});

describe("a key that is revoked", () => {
  it("is nobody's, wherever else it is written", () => {
    const known = new KnownHosts([line("box"), `@revoked ${line("somebody.else")}`].join("\n"));
    expect(known.complaint("box", 22, ONE)).toMatch(/is revoked$/);
    expect(known.typesFor("somebody.else", 22)).toEqual([]);
    expect(known.complaint("somebody.else", 22, OTHER)).toMatch(UNKNOWN);
  });
});

describe("a file", () => {
  it("may have blank lines, comments, and authorities nobody asks", () => {
    const known = new KnownHosts(`# hosts\r\n\n  ${line("box")} me@here\r\n@cert-authority ${line("*")}\n`);
    expect(known.complaint("box", 22, ONE)).toBeUndefined();
    expect(known.complaint("other", 22, ONE)).toMatch(UNKNOWN);
  });

  it.each([
    ["box", "line 2: not a host key"],
    ["box ssh-ed25519", "line 2: not a host key"],
    ["box ssh-ed25519 not*base64", "line 2: not a host key"],
    [line("box", RSA), "line 2: not the kind of key it says"],
    ["box ssh-ed25519 AAA=", "line 2: not the kind of key it says"],
    [`@future ${line("box")}`, "line 2: unknown marker @future"],
  ])("is refused as a whole for %j", (bad, message) => {
    expect(() => new KnownHosts(`${line("fine")}\n${bad}`)).toThrow(message);
  });
});
