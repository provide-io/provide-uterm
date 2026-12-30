//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  clearLayoutRequest,
  compatibleLayouts,
  layoutPrefix,
  queueLayout,
  takeLayoutRequest,
  validLayoutName,
} from "./workspace-handoff.js";

const ids = ["red", "blue"];
const path = "/assets/panels.html?term=red,blue&fill=terminal";
const key = "uterm.layout-request.v1";
const name = "Review ops";
const leaf = (slot: number, label = "") => ({ pane: "terminal", slot, label });
const pair = (first: unknown = leaf(1), second: unknown = leaf(2)) => ({ dir: "row", ratio: 0.6, first, second });
function save(title: string, layout: unknown = pair()) {
  localStorage.setItem(layoutPrefix + title, JSON.stringify({ version: 1, layout }));
}

beforeEach(() => {
  vi.spyOn(document, "referrer", "get").mockReturnValue(`${location.origin}/app/`);
  history.replaceState(null, "", path);
  save(name);
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  history.replaceState(null, "", "/");
});

describe("linked workspaces", () => {
  it("shows only safe names and terminal layouts that cover every selected slot", () => {
    save("One", leaf(1));
    save("Three", pair(leaf(1), leaf(3)));
    save("Desk", pair(leaf(1), { pane: "vnc", slot: 1, label: "Desktop" }));
    save("Unassigned", pair(leaf(1), leaf(1)));
    save("Invalid label", pair(leaf(1, "Hidden\u202e")));
    save("Repeated", pair(leaf(2), pair()));
    save("Fake\nname");
    localStorage.setItem(`${layoutPrefix}Broken`, "[");
    localStorage.setItem("lunch.layout.v1.Lab", "{}");
    expect(compatibleLayouts(ids)).toEqual(["Repeated", name]);
    expect(compatibleLayouts(["red", "blue", "green"])).toEqual([]);
    expect(compatibleLayouts([])).toEqual([]);
    for (const bad of [null, "", " spaced", "\u202e", "x".repeat(49)]) expect(validLayoutName(bad)).toBe(false);
  });
  it("consumes a canonical plan exactly once without copying transport settings", () => {
    localStorage.setItem(
      layoutPrefix + name,
      JSON.stringify({ version: 1, token: "private", layout: pair({ ...leaf(1), url: "wss://private" }) }),
    );
    queueLayout(ids, name, path);
    expect(sessionStorage.getItem(key)).not.toContain("private");
    const request = takeLayoutRequest();
    expect(request).toMatchObject({ name });
    expect(request && "plan" in request && JSON.parse(request.plan)).toEqual({ version: 1, layout: pair() });
    expect(takeLayoutRequest()).toBeNull();
  });
  it("validates the exact deployment path and order, including grids", () => {
    const mounted = "/portal/assets/panels.html?term=red,green,blue&fill=terminal&arrange=grid";
    save(name, pair(leaf(3), pair()));
    queueLayout(["red", "green", "blue"], name, mounted);
    history.replaceState(null, "", mounted);
    expect(takeLayoutRequest()).toMatchObject({ name });
  });
  it.each([
    `/other${path}`,
    path.replace("red,blue", "blue,red"),
    `${path}&mode=other`,
    `${path}#layout`,
    `${path}&vnc=desktop`,
  ])("discards an unrelated arrival %s", (href) => {
    queueLayout(ids, name);
    history.replaceState(null, "", href);
    expect(takeLayoutRequest()).toBeNull();
    expect(sessionStorage.getItem(key)).toBeNull();
  });
  it.each(["", "https://other.invalid/dashboard"])("requires dashboard provenance %s", (referrer) => {
    queueLayout(ids, name);
    vi.spyOn(document, "referrer", "get").mockReturnValue(referrer);
    expect(takeLayoutRequest()).toBeNull();
    expect(sessionStorage.getItem(key)).toBeNull();
  });
  it.each([-1, 30001])("rejects clock drift or expiry (%i)", (age) => {
    vi.useFakeTimers();
    const t = Date.now();
    vi.setSystemTime(t);
    queueLayout(ids, name);
    vi.setSystemTime(t + age);
    expect(takeLayoutRequest()).toBeNull();
  });
  it("prevents a changed, deleted or stale layout from replacing current selections", () => {
    queueLayout(ids, name);
    save(name, pair(leaf(2), leaf(1)));
    expect(takeLayoutRequest()).toMatchObject({ problem: expect.stringContaining("changed") });
    queueLayout(ids, name);
    localStorage.clear();
    expect(takeLayoutRequest()).toMatchObject({ problem: expect.stringContaining("removed") });
    expect(() => queueLayout(ids, name)).toThrow("Choose a saved layout");
    save(name);
    queueLayout(ids, name);
    clearLayoutRequest();
    expect(takeLayoutRequest()).toBeNull();
  });
  it("rejects unexpected sources, stale handoffs, corrupted data and unrelated destinations", () => {
    for (const bad of [["alpha"], ["red", "red"], ["red", "user~other"], ["a", "b", "c", "d", "e"]]) {
      queueLayout(ids, name);
      expect(() => queueLayout(bad, name)).toThrow("different live terminals");
      expect(takeLayoutRequest()).toBeNull();
    }
    for (const url of [`//other.invalid${path}`, `${path}&foo=bar`, `${path}#layout`, "/other"]) {
      expect(() => queueLayout(ids, name, url)).toThrow("Open Panels");
    }
    for (const value of ["{}", "null", "[", "x".repeat(70001)]) {
      sessionStorage.setItem(key, value);
      expect(takeLayoutRequest()).toBeNull();
    }
  });
  it("keeps ordinary navigation possible with blocked browser storage", () => {
    const denied = new Proxy(
      {},
      {
        get() {
          throw new Error("private");
        },
        ownKeys() {
          throw new Error("private");
        },
      },
    );
    vi.stubGlobal("sessionStorage", denied);
    expect(() => queueLayout(ids, name)).toThrow("storage is unavailable");
    expect(takeLayoutRequest()).toBeNull();
    vi.stubGlobal("localStorage", denied);
    expect(compatibleLayouts(ids)).toEqual([]);
    expect(() => queueLayout(ids, name)).toThrow("storage is unavailable");
  });
});
