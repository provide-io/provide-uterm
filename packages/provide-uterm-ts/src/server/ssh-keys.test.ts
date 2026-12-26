//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The registered keys, as far as `ssh-login.test.ts` does not play them. */

import { describe, expect, it, vi } from "vitest";
import { MemoryControlPlane, type SshKeyRecord, transact } from "../controlplane/index.ts";
import { parsePublicKey } from "../sshlogin/index.ts";
import { KEY_LINES } from "../testing/gateway.ts";
import { known } from "../testing/socket-harness.ts";
import { isNoPerson, MAX_KEYS, SshKeys, SshKeyTakenError, TooManySshKeysError } from "./ssh-keys.ts";

const ALICE = known("alice", ["operator"]);
const [LAPTOP, OTHER] = KEY_LINES.map(parsePublicKey) as [
  ReturnType<typeof parsePublicKey>,
  ReturnType<typeof parsePublicKey>,
];

function build() {
  const clock = { now: 1000 };
  const plane = new MemoryControlPlane();
  return { clock, plane, keys: new SshKeys(plane, 30, () => clock.now) };
}

describe("the registered keys", () => {
  it("are changed one after the other", async () => {
    const { keys } = build();
    const outcomes = await Promise.allSettled([keys.addOwn(ALICE, LAPTOP, "a"), keys.addOwn(ALICE, LAPTOP, "b")]);
    expect(outcomes.map(({ status }) => status)).toEqual(["fulfilled", "rejected"]);
    expect((outcomes[1] as PromiseRejectedResult).reason).toBeInstanceOf(SshKeyTakenError);
    expect((await keys.listFor(ALICE, false)).map(({ name }) => name)).toEqual(["a"]);
  });

  it("are no more than the server has room for", async () => {
    const { keys, plane } = build();
    const tx = await plane.begin();
    const { sshKeys } = tx;
    await tx.rollback();
    const count = vi.spyOn(Object.getPrototypeOf(sshKeys), "countSshKeys");
    count.mockResolvedValueOnce(MAX_KEYS);
    const refused = keys.addOwn(ALICE, LAPTOP, "a");
    await expect(refused).rejects.toThrow(TooManySshKeysError);
    await expect(refused).rejects.toThrow("this server has no room for another key");
    count.mockResolvedValueOnce(MAX_KEYS - 1);
    await keys.addOwn(ALICE, LAPTOP, "a");
    count.mockRestore();
  });

  it("note a sign-in once a minute, unless the role is another", async () => {
    const { keys, clock } = build();
    await keys.addOwn(ALICE, LAPTOP, "a");
    const seen = async () => (await keys.listFor(ALICE, false)).map(({ role, lastSeenAt }) => [role, lastSeenAt])[0];
    for (const [now, roles, expected] of [
      [1010, ["operator"], ["operator", 1010]],
      [1069, ["operator"], ["operator", 1010]],
      [1069, ["viewer"], ["viewer", 1069]],
      [1070, ["operator"], ["operator", 1070]],
      [1130, ["operator"], ["operator", 1130]],
    ] as const) {
      clock.now = now;
      await keys.signedIn(known("alice", [...roles]));
      expect(await seen()).toEqual(expected);
    }
  });

  it("remember of ten thousand people that they signed in, the latest of them", async () => {
    const { keys, plane } = build();
    const begun = vi.spyOn(plane, "begin");
    const signIn = async (name: string) => {
      begun.mockClear();
      await keys.signedIn(known(name, ["viewer"]));
      return begun.mock.calls.length;
    };
    for (let count = 0; count < 10_000; count += 1) {
      await signIn(`p${count}`);
    }
    // Known with another role now, and so the latest.
    await keys.signedIn(known("p0", ["admin"]));
    await keys.signedIn(known("p0", ["viewer"]));
    expect([await signIn("p0"), await signIn("p1")]).toEqual([0, 0]);
    await signIn("one more");
    expect([await signIn("p0"), await signIn("p2"), await signIn("p1")]).toEqual([0, 0, 1]);
  });

  it("follow nobody's sign-in but the person's own", async () => {
    const { keys, clock } = build();
    await keys.addOwn(ALICE, LAPTOP, "a");
    clock.now += 100;
    await keys.signedIn(known("alice", ["viewer"], "session.read"));
    const [{ role, lastSeenAt }] = (await keys.listFor(ALICE, false)) as [SshKeyRecord];
    expect([role, lastSeenAt]).toEqual(["operator", 1000]);
  });

  it("are for a person, whose name may look a little like another's", () => {
    expect(["share:a", "apikey:a", "anonymous"].map(isNoPerson)).toEqual([true, true, true]);
    expect(["my-share:a", "timeshare:a", "shared"].map(isNoPerson)).toEqual([false, false, false]);
  });

  it("look up what is there of several", async () => {
    const { keys, plane } = build();
    await keys.addOwn(ALICE, LAPTOP, "a");
    const found = await keys.lookUpAll([LAPTOP.fingerprint, OTHER.fingerprint]);
    expect([...found].map(([fingerprint, { name }]) => [fingerprint, name])).toEqual([[LAPTOP.fingerprint, "a"]]);
    // Looking changes nothing, and says nothing of a use.
    await keys.lookUp(LAPTOP.fingerprint, false);
    expect(await transact(plane, (tx) => tx.sshKeys.getSshKey(LAPTOP.fingerprint))).not.toHaveProperty("lastUsedAt");
  });
});
