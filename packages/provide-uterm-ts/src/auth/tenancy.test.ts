//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


import { describe, expect, it, vi } from "vitest";
import { belongsTo, identityIn, identityOf, isOfOneTenant, isOwnerIn, namesSession } from "./tenancy.ts";

const ALICE = { subject_id: "alice", tenant_id: "acme" };
const NAMESAKE = { subject_id: "alice", tenant_id: "globex" };
const NOBODYS = { subject_id: "alice", tenant_id: null };
const SESSION = { session_id: "s1", owner: "alice", tenant_id: "acme" };

describe("who somebody is", () => {
  it("is a name within a tenant", () => {
    expect([ALICE, NAMESAKE, NOBODYS].map(identityOf)).toEqual(["acme/alice", "globex/alice", "/alice"]);
    expect(identityOf({ subject_id: "alice" })).toBe("/alice");
    expect(identityIn(undefined, "a/b")).toBe("/a/b");
  });

  it("is an owner in the tenant of what is owned", () => {
    expect([ALICE, NAMESAKE, NOBODYS].map((one) => isOwnerIn(one, SESSION))).toEqual([true, false, false]);
    expect(isOwnerIn({ ...ALICE, subject_id: "bob" }, SESSION)).toBe(false);
    expect(isOwnerIn(NOBODYS, { owner: "alice" })).toBe(true);
    expect(isOwnerIn(NOBODYS, { owner: null })).toBe(false);
  });
});

describe("what is of a tenant", () => {
  it.each([null, undefined, ""])("takes %j for no tenant", (none) => {
    expect(isOfOneTenant({ subject_id: "a", tenant_id: none }, {})).toBe(true);
    expect(isOfOneTenant({ subject_id: "a" }, { tenant_id: none })).toBe(true);
    expect(isOfOneTenant({ subject_id: "a", tenant_id: none }, SESSION)).toBe(false);
    expect(isOfOneTenant(ALICE, { tenant_id: none })).toBe(false);
  });

  it("does not take a tenant in other letters for the same", () => {
    expect(isOfOneTenant({ ...ALICE, tenant_id: "Acme" }, SESSION)).toBe(false);
  });
});

describe("a grant for one session", () => {
  it.each([
    [{ subject_id: "share:s1:abc" }, true],
    [{ subject_id: "share:s10:abc" }, false],
    [{ subject_id: "share:s1" }, false],
    [{ subject_id: "x-share:s1:abc" }, false],
    [{ subject_id: "bob", admin_session_scope: "s1" }, true],
    [{ subject_id: "bob", admin_session_scope: "s2" }, false],
    [{ subject_id: "bob", admin_session_scope: null }, false],
  ])("%j", (member, names) => {
    expect(namesSession(member, "s1")).toBe(names);
  });
});

describe("what somebody reaches", () => {
  const never = () => {
    throw new Error("nobody asks whether they are an admin");
  };

  it("is all of their own tenant, whoever they are", async () => {
    await expect(belongsTo(ALICE, SESSION, never)).resolves.toBe(true);
    await expect(belongsTo(NOBODYS, { session_id: "s1" }, never)).resolves.toBe(true);
  });

  it("is nothing of another, not even for an admin or by the name of a session", async () => {
    await expect(belongsTo(NAMESAKE, SESSION, never)).resolves.toBe(false);
    await expect(belongsTo(ALICE, { session_id: "s1" }, never)).resolves.toBe(false);
    await expect(belongsTo({ ...NAMESAKE, subject_id: "share:s1:x" }, SESSION, never)).resolves.toBe(false);
  });

  it.each([true, false])("is everything for an admin without a tenant (%j)", async (admin) => {
    const isAdmin = vi.fn(async () => admin);
    await expect(belongsTo(NOBODYS, SESSION, isAdmin)).resolves.toBe(admin);
    await expect(belongsTo(NOBODYS, { tenant_id: "acme" }, isAdmin)).resolves.toBe(admin);
    expect(isAdmin).toHaveBeenCalledTimes(2);
  });

  it("is the one session that a link names", async () => {
    const link = { subject_id: "share:s1:abc" };
    await expect(belongsTo(link, SESSION, never)).resolves.toBe(true);
    await expect(belongsTo(link, { ...SESSION, session_id: "s2" }, () => false)).resolves.toBe(false);
    await expect(belongsTo({ subject_id: "share:undefined:x" }, { tenant_id: "acme" }, () => false)).resolves.toBe(
      false,
    );
  });
});
