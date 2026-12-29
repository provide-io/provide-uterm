//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a tunnel link is good for, beside its holder's own sign-in. */

import { describe, expect, it } from "vitest";
import { known } from "../testing/socket-harness.ts";
import { type Caller, LOCAL_AUTHORIZATION } from "./authorization-provider.ts";
import { Authorization } from "./authorization-service.ts";

const SESSION = { session_id: "s1", owner: "alice", visibility: "private", connector_type: "shell" };
const PROFILE = { profile_id: "p1", owner: "alice", visibility: "shared", connector_type: "shell" };
const HIJACK = "session.control.hijack";

const SHARE: Caller = {
  ...known("share:s1:viewer", ["viewer"]),
  scopes: new Set(["session.read"]),
  tunnel_share: true,
};
const CONTROL: Caller = { ...known("share:s1:operator", ["admin"], "s1"), scopes: new Set(["*"]) };
/** Somebody who has a link and did not sign in. */
const guest = (link: Caller): Caller => ({ ...known(link.subject_id, []), link });
const signedIn = (name: string, role: string, link: Caller): Caller => ({ ...known(name, [role]), link });

type Rules = Omit<Required<typeof LOCAL_AUTHORIZATION>, "listening">;

/** The server's own rules, and a note of whom they were asked about. */
function noting(answers: Partial<typeof LOCAL_AUTHORIZATION> = {}) {
  const asked: [string, string, boolean][] = [];
  const provider = new Proxy({ ...LOCAL_AUTHORIZATION, ...answers } as Rules, {
    get: (rules, what: keyof Rules) => (caller: Caller, about: never, action: never) => {
      asked.push([what, caller.subject_id, caller.link !== undefined]);
      return rules[what](caller, about, action);
    },
  });
  return { asked, authorization: new Authorization(provider) };
}

describe("somebody who only holds a link", () => {
  it.each([
    ["share", SHARE, true, false, false, "viewer"],
    ["control", CONTROL, true, true, true, "admin"],
  ] as const)("is at the terminal what the %s link is", async (_name, link, reads, records, drives, role) => {
    const authorization = new Authorization();
    const caller = guest(link);
    expect(await authorization.canReadSession(caller, SESSION)).toBe(reads);
    expect(await authorization.canReadRecording(caller, SESSION)).toBe(records);
    expect(await authorization.canDriveSession(caller, SESSION, HIJACK)).toBe(drives);
    expect(await authorization.browserRole(caller, SESSION)).toBe(role);
    const other = { ...SESSION, session_id: "s2" };
    expect(await authorization.canReadSession(caller, other)).toBe(false);
    expect(await authorization.canDriveSession(caller, other, HIJACK)).toBe(false);
  });

  it("may do nothing else, and no policy engine is asked about it", async () => {
    const yes = async () => true;
    const everything = {
      hasCapability: yes,
      isAdmin: yes,
      isOwner: yes,
      canCreateSession: yes,
      canMutateSession: yes,
      canReadSession: yes,
      canMutateProfile: yes,
    };
    const { asked, authorization } = noting(everything);
    const caller = guest(CONTROL);
    expect(await authorization.hasCapability(caller, "session.read")).toBe(false);
    expect(await authorization.isAdmin(caller)).toBe(false);
    expect(await authorization.isOwner(caller, SESSION)).toBe(false);
    expect(await authorization.canCreateSession(caller)).toBe(false);
    expect(await authorization.canMutateSession(caller, SESSION, "session.control.update")).toBe(false);
    expect(await authorization.canReadSession(caller, SESSION, { byLink: false })).toBe(false);
    expect(await authorization.canMutateProfile(caller, PROFILE)).toBe(false);
    expect(await authorization.canReadProfile(caller, { ...PROFILE, visibility: "private" })).toBe(false);
    expect(asked).toEqual([]);
  });
});

describe("somebody who signed in and holds a link", () => {
  it("is asked about by their own name, whatever is not at the terminal", async () => {
    const { asked, authorization } = noting();
    const alice = signedIn("alice", "operator", SHARE);
    await authorization.hasCapability(alice, "session.read");
    await authorization.isAdmin(alice);
    expect(await authorization.isOwner(alice, SESSION)).toBe(true);
    expect(await authorization.canCreateSession(alice)).toBe(true);
    expect(await authorization.canMutateSession(alice, SESSION, "session.control.update")).toBe(true);
    expect(await authorization.canReadProfile(alice, PROFILE)).toBe(true);
    expect(await authorization.canMutateProfile(alice, PROFILE)).toBe(true);
    expect(await authorization.canReadSession(alice, SESSION, { byLink: false })).toBe(true);
    expect(new Set(asked.map(([, name]) => name))).toEqual(new Set(["alice"]));
    expect(asked.map(([what]) => what)).toEqual([
      "hasCapability",
      "isAdmin",
      "isOwner",
      "canCreateSession",
      "canMutateSession",
      "canReadProfile",
      "canMutateProfile",
      "canReadSession",
    ]);
  });

  it("may at the terminal what either may, the link asked first and without one of its own", async () => {
    const { asked, authorization } = noting();
    const alice = signedIn("alice", "operator", SHARE);
    expect(await authorization.canReadRecording(alice, SESSION)).toBe(true);
    expect(await authorization.canDriveSession(alice, SESSION, "session.control.mode")).toBe(true);
    expect(await authorization.canReadSession(alice, SESSION)).toBe(true);
    expect(asked).toEqual([
      ["canReadRecording", "share:s1:viewer", false],
      ["canReadRecording", "alice", false],
      ["canMutateSession", "share:s1:viewer", false],
      ["canMutateSession", "alice", false],
      ["canReadSession", "share:s1:viewer", false],
    ]);
  });

  it.each([
    ["bob", "viewer", SHARE, "viewer"],
    ["bob", "operator", SHARE, "viewer"],
    ["alice", "operator", SHARE, "operator"],
    ["carol", "admin", SHARE, "admin"],
    ["bob", "viewer", CONTROL, "admin"],
    ["alice", "operator", CONTROL, "admin"],
  ])("is in a browser the higher of the two: %s, %s", async (name, role, link, expected) => {
    expect(await new Authorization().browserRole(signedIn(name, role, link), SESSION)).toBe(expected);
  });

  it.each([
    ["alice", "operator", "viewer"],
    ["carol", "admin", "admin"],
  ])("is no more than a viewer of a ushell session without being an admin: %s", async (name, role, expected) => {
    const { asked, authorization } = noting();
    const session = { ...SESSION, connector_type: "ushell" };
    expect(await authorization.browserRole(signedIn(name, role, CONTROL), session)).toBe(expected);
    expect(asked.some(([what]) => what === "browserRole")).toBe(expected === "admin");
  });

  it("is let in by the link when the access of the token was taken back", async () => {
    const { asked, authorization } = noting();
    authorization.revocations.revoke("s1", 100);
    const embedded = { ...known("share:s1:ann", ["viewer"]), claims: { iat: 50 } };
    expect(await authorization.canReadSession(embedded, SESSION)).toBe(false);
    expect(asked).toEqual([]);
    expect(await authorization.canReadSession({ ...embedded, link: SHARE }, SESSION, { byLink: false })).toBe(false);
    expect(await authorization.canReadSession({ ...embedded, link: SHARE }, SESSION)).toBe(true);
    expect(authorization.revocations.revoked({ ...embedded, link: SHARE }, "s1")).toBe(false);
    expect(authorization.revocations.revoked(SHARE, "s1")).toBe(false);
  });
});

describe("a browser of the server's own shell", () => {
  const ushell = { ...SESSION, connector_type: "ushell" };

  it("is a viewer unless its caller is an admin, whatever else is said of them", async () => {
    const { asked, authorization } = noting({ browserRole: async () => "admin" });
    expect(await authorization.browserRole(signedIn("alice", "operator", CONTROL), ushell)).toBe("viewer");
    expect(asked.map(([what]) => what)).not.toContain("browserRole");
    expect(await authorization.browserRole(known("carol", ["admin"]), ushell)).toBe("admin");
  });
});
