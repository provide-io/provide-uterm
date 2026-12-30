//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { beforeEach, describe, expect, it } from "vitest";
import { rememberPosition, resumeIndex } from "./replayPosition";

const entries = [1, 2, 3].map(ts => ({ ts, event: "read", payload: {}, screen: "private" }));

describe("replay position", () => {
  beforeEach(() => sessionStorage.clear());

  it("resumes by timestamp in a shifting tail without storing terminal content", () => {
    rememberPosition("a", 1, 2);
    expect(resumeIndex("a", 1, entries.slice(1))).toBe(0);
    expect(resumeIndex("a", 1, entries)).toBe(1);
    expect(sessionStorage.getItem(sessionStorage.key(0) ?? "")).toEqual('{"origin":1,"ts":2}');
  });

  it("ignores stale positions, another session, a missing timestamp or malformed data", () => {
    rememberPosition("a", null, 2);
    expect(sessionStorage.length).toBe(0);
    rememberPosition("a", 1, 2);
    expect(resumeIndex("b", 1, entries)).toBe(2);
    expect(resumeIndex("a", 2, entries)).toBe(2);
    expect(resumeIndex("a", null, entries)).toBe(2);
    expect(resumeIndex("a", 1, [])).toBe(0);
    sessionStorage.setItem(sessionStorage.key(0) ?? "", "not json");
    expect(resumeIndex("a", 1, entries)).toBe(2);
  });
});
