//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the commands that go through a tunnel server share. */

import { userInfo } from "node:os";
import { describe, expect, it } from "vitest";
import { shareEnvironment, whenStopped } from "./tunnel-common.ts";

describe("the end of a command", () => {
  it("does what is to be done at the end, at once when that has been", () => {
    const stop = new AbortController();
    const done: string[] = [];
    whenStopped(stop.signal, () => done.push("first"));
    whenStopped(stop.signal, () => done.push("forgotten"))();
    expect(done).toEqual([]);
    stop.abort();
    whenStopped(stop.signal, () => done.push("late"));
    expect(done).toEqual(["first", "late"]);
  });
});

describe("who shares", () => {
  it("is whom the environment names, or the user this runs as", () => {
    expect(shareEnvironment({ LOGNAME: "", USER: "bob", USERNAME: "eve" }).getUser()).toBe("bob");
    expect(shareEnvironment({}).getUser()).toBe(userInfo().username);
  });
});
