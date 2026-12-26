//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { beforeEach, describe, expect, it } from "vitest";
import { pamEvent } from "../../testing/pam-login.ts";
import { GONE_GRACE_S, loginSessionId, MAX_LOGINS, OpenLogins, ttySlug } from "./logins.ts";

const RANDOM = /-r[0-9a-f]{8}$/;

/** When each process began. */
const began = new Map<number, number>();
const startTicks = (pid: number) => began.get(pid);
let now = 0;
beforeEach(() => {
  began.clear();
  now = 1000;
});

describe("the id of a login", () => {
  it.each([
    ["/dev/pts/3", "3"],
    ["pts/3", "3"],
    ["ssh", "ssh"],
    ["tty.of:7", "tty-of-7"],
    ["/dev/..x..", "x"],
    ["/dev/", "tty"],
    ["", "tty"],
    ["äö", "tty"],
  ])("takes from the terminal %j what an id can hold", (tty, slug) => expect(ttySlug(tty)).toBe(slug));

  it("is that of its terminal, or of its process and when that began", () => {
    began.set(7, 88);
    expect(loginSessionId(pamEvent(), startTicks)).toBe("pam-ada-3");
    expect(loginSessionId(pamEvent({ tty: "" }), startTicks)).toBe("pam-ada-tty-7-88");
    expect(loginSessionId(pamEvent({ mode: "capture" }), startTicks)).toBe("pam-ada-capture-7-88");
    expect(loginSessionId(pamEvent({ captureSocket: "/run/x" }), startTicks)).toBe("pam-ada-capture-7-88");
  });

  it("is never the same twice where the system does not say when a process began", () => {
    const [one, other] = [1, 2].map(() => loginSessionId(pamEvent({ mode: "capture" }), startTicks));
    expect(one).toMatch(RANDOM);
    expect(other).toMatch(RANDOM);
    expect(one).not.toBe(other);
  });
});

describe("the logins that are open", () => {
  const capture = (pid: number, username = "ada") => pamEvent({ mode: "capture", pid, username });
  const logins = () => new OpenLogins(startTicks, () => now);

  it("have the id at the close that they had at the open", () => {
    const open = logins();
    const id = open.open(capture(7));
    expect(open.has(capture(7), id)).toBe(true);
    expect(open.has(capture(7, "bob"), id)).toBe(false);
    expect(open.has(capture(8), id)).toBe(false);
    expect(open.has(capture(7), "another")).toBe(false);
    expect(open.close(capture(7))).toBe(id);
    expect(open.has(capture(7), id)).toBe(false);
  });

  it("are asked anew at a close whose open nobody heard", () => {
    began.set(7, 88);
    expect(logins().close(capture(7))).toBe("pam-ada-capture-7-88");
  });

  it("are forgotten a while after their process has gone", () => {
    const open = logins();
    began.set(7, 88);
    const id = open.open(capture(7));
    began.set(7, 99);
    // Something has to happen for anybody to look.
    open.close(capture(1));
    now += GONE_GRACE_S - 1;
    open.close(capture(1));
    expect(open.has(capture(7), id)).toBe(true);
    now += 1;
    open.close(capture(1));
    expect(open.has(capture(7), id)).toBe(false);
  });

  it("are given that while from when they were last seen gone", () => {
    const open = logins();
    began.set(7, 88);
    const id = open.open(capture(7));
    began.delete(7);
    open.close(capture(1));
    began.set(7, 88);
    now += GONE_GRACE_S;
    open.close(capture(1));
    began.delete(7);
    open.close(capture(1));
    expect(open.has(capture(7), id)).toBe(true);
  });

  it("are kept where nothing can tell whether they have gone", () => {
    const open = logins();
    const [random, terminal] = [open.open(capture(7)), open.open(pamEvent({ pid: 8 }))];
    for (let i = 0; i < 3; i++) {
      now += GONE_GRACE_S;
      open.close(capture(1));
    }
    expect([open.has(capture(7), random), open.has(pamEvent({ pid: 8 }), terminal)]).toEqual([true, true]);
  });

  it("are no more than so many, of which the oldest go", () => {
    const open = logins();
    const ids = Array.from({ length: MAX_LOGINS }, (_, pid) => open.open(capture(pid)));
    // Told of again, it is the newest.
    ids[0] = open.open(capture(0));
    open.open(capture(MAX_LOGINS));
    expect(ids.map((id, pid) => open.has(capture(pid), id)).filter((has) => !has)).toHaveLength(1);
    expect(open.has(capture(1), ids[1] as string)).toBe(false);
  });
});
