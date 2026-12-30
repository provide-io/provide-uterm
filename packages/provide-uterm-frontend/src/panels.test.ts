//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const vncHandles = vi.hoisted(() => [] as Array<{ disconnect: ReturnType<typeof vi.fn> }>);
const attachVnc = vi.hoisted(() =>
  vi.fn((_screen, _params, options) => {
    const handle = { disconnect: vi.fn() };
    vncHandles.push(handle);
    options?.onStatus?.("connected", "Connected");
    return handle;
  }),
);
vi.mock("./vnc-page.js", () => ({ attachVnc }));
vi.mock("./terminal-element.js", () => ({ registerTerminalElement: vi.fn() }));

import { PanelsPage } from "./panels.js";

class StubTerminal extends HTMLElement {
  config: Record<string, unknown> = {};
  connect = vi.fn();
}
if (!customElements.get("uterm-terminal")) customElements.define("uterm-terminal", StubTerminal);

beforeEach(() => {
  vi.useFakeTimers();
  attachVnc.mockClear();
  vncHandles.length = 0;
  document.body.innerHTML = `<span id="panels-count"></span><div id="panels-stage"></div>`;
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

describe("PanelsPage", () => {
  it("mounts VNC sources, recursively splits, closes, and disposes removed panes", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    const page = new PanelsPage(stage, "?vnc=w1~h1~t1,w2~h2~t2");
    expect(page.leafCount).toBe(2);
    expect(attachVnc).toHaveBeenCalledTimes(2);
    expect(document.getElementById("panels-count")?.textContent).toBe("2");

    const firstLeaf = (stage.querySelector(".pane") as HTMLElement).dataset.leaf as string;
    page.splitPane(firstLeaf);
    expect(page.leafCount).toBe(3);
    expect(attachVnc).toHaveBeenCalledTimes(3);
    const liveLeaf = (stage.querySelector(".pane") as HTMLElement).dataset.leaf as string;
    page.closePane(liveLeaf);
    expect(page.leafCount).toBe(2);
    expect(vncHandles.some((handle) => handle.disconnect.mock.calls.length > 0)).toBe(true);

    page.nautilus();
    expect(page.leafCount).toBe(4);
    expect(stage.querySelector(".split-row, .split-col")).not.toBeNull();
  });

  it("mounts terminal pools and connects custom elements asynchronously", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    new PanelsPage(stage, "?term=alpha~browser,beta~raw");
    vi.runOnlyPendingTimers();
    const terminals = stage.querySelectorAll<StubTerminal>("uterm-terminal");
    expect(terminals).toHaveLength(1);
    expect(terminals[0]?.config).toMatchObject({ wsUrl: "/ws/browser/alpha/term", title: "alpha" });
    expect(terminals[0]?.connect).toHaveBeenCalledOnce();
  });

  it("renders explicit empty-source badges and refuses to close the last pane", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    const page = new PanelsPage(stage, "");
    expect(stage.textContent).toContain("no vnc source");
    expect(stage.textContent).toContain("no term source");
    const leaves = Array.from(stage.querySelectorAll<HTMLElement>(".pane"));
    page.closePane(leaves[0]?.dataset.leaf ?? "");
    page.closePane((stage.querySelector(".pane") as HTMLElement).dataset.leaf ?? "");
    expect(page.leafCount).toBe(1);
  });

  it("assigns one code and accent per VNC source, independent of view, lease and layout", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    const page = new PanelsPage(stage, "?vnc=lab~leaseA~cat,lab~leaseB~cat,lab~leaseC~rain,other~leaseD~cat");
    const panes = () => Array.from(stage.querySelectorAll<HTMLElement>(".pane"));
    const code = (pane: HTMLElement) => pane.querySelector(".pane-code")?.textContent;
    const hue = (pane: HTMLElement) => pane.style.getPropertyValue("--source-hue");
    const [first, second] = panes();
    expect(panes().map(code)).toEqual(["V1", "V1"]);
    expect(first?.querySelector(".pane-name")?.textContent).toBe("cat · lab");
    expect(first?.querySelector(".pane-badge")?.textContent).toBe("Connected");
    page.nautilus();
    const initial = panes();
    expect(new Set(initial.map(hue)).size).toBe(3);
    expect(new Set(initial.map(code)).size).toBe(3);
    expect(new Set(initial.map((p) => p.querySelector(".pane-number")?.textContent)).size).toBe(4);
    page.closePane(first?.dataset.leaf ?? "");
    page.splitPane(second?.dataset.leaf ?? "");
    expect(panes().filter((p) => code(p) === "V1")).toHaveLength(2);
    expect(second?.querySelector(".pane-number")?.textContent).toBe("#2");
    expect(second?.querySelector(".pane-btn")?.getAttribute("aria-label")).toBe("Split pane 2");
    expect(stage.innerHTML).not.toContain("lease");
  });

  it("never copies a lease-bearing connection error into the pane", () => {
    attachVnc.mockImplementationOnce((_screen, _params, options) => {
      options.onStatus("error", "Cannot connect to /hijack/private-lease/gui/vnc");
      return { disconnect: vi.fn() };
    });
    const stage = document.getElementById("panels-stage") as HTMLElement;
    new PanelsPage(stage, "?vnc=lab~private-lease~cat");
    expect(stage.querySelector(".pane-badge")?.textContent).toBe("Error");
    expect(stage.innerHTML).not.toContain("private-lease");
  });

  it("tracks terminal socket events separately from stable source names and codes", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    const page = new PanelsPage(stage, "?term=lab~browser,lab~raw&vnc=lab~secret~lab");
    page.nautilus();
    const terms = stage.querySelectorAll(".pane-term");
    expect(Array.from(terms, (p) => p.querySelector(".pane-code")?.textContent)).toEqual(["T2", "T2"]);
    const term = terms[0]?.querySelector("uterm-terminal") as HTMLElement;
    const badge = terms[0]?.querySelector(".pane-badge");
    expect(badge?.textContent).toBe("");
    for (const connected of [true, false]) {
      term.dispatchEvent(new CustomEvent("uterm:connection", { detail: { connected } }));
      expect(badge?.textContent).toBe(connected ? "Connected" : "Disconnected");
    }
    term.dispatchEvent(new CustomEvent("uterm:close", { detail: { willReconnect: true } }));
    expect(badge?.textContent).toBe("Connecting");
    expect(terms[0]?.querySelector(".pane-name")?.textContent).toBe("lab");
  });

  it("distinguishes turns from connection state and clears stale pins", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    new PanelsPage(stage, "?term=lab~browser");
    const pane = stage.querySelector(".pane-term") as HTMLElement;
    const terminal = pane.querySelector("uterm-terminal")!;
    const receive = terminal.config.onPresenceMessage!;
    const label = pane.querySelector(".pane-people") as HTMLElement;
    const overlay = pane.querySelector("uterm-cursor-overlay")!;
    receive({
      type: "presence_sync",
      users: [
        { user_id: "x", name: "Sam", color: "#aabbcc", is_owner: true, pin: { line: 3 } },
        { user_id: "y", name: "Lee", color: "invalid" },
      ],
    });
    expect(label.textContent).toBe("Turn · Sam");
    expect(label.title).toContain("Lee");
    expect(overlay.users[0]?.pin?.line).toBe(3);
    receive({ type: "control_transfer", to_user_id: "y", queued_keys: "private" });
    expect(label.textContent).toBe("Turn · Lee");
    expect(overlay.ownerId).toBe("y");
    expect(stage.innerHTML).not.toContain("private");
    receive({ type: "presence_leave", user_id: "y" });
    expect(label.textContent).toBe("Sam");
    receive({ type: "presence_update", user_id: "x", pin: null });
    expect(overlay.users).toHaveLength(0);
    terminal.dispatchEvent(new CustomEvent("uterm:close", { detail: { willReconnect: true } }));
    expect(label.hidden).toBe(true);
    expect(label.title).toBe("");
    expect(pane.querySelector(".pane-badge")?.textContent).toBe("Connecting");
  });
});

describe("portable layouts", () => {
  it("preserves labels and pool positions without disclosing connection information", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    const page = new PanelsPage(stage, "?vnc=private-worker~secret~desktop&term=user-a,user-b");
    const term = stage.querySelector<HTMLElement>(".pane-term");
    if (!term) throw new Error("missing terminal");
    term.dataset.label = "Go · June";
    page.nautilus();
    const text = page.exportLayout();
    expect(text).not.toMatch(/secret|private-worker|desktop|user-a|user-b/);
    page.restoreLayout(text);
    expect(page.exportLayout()).toBe(text);
    expect(Array.from(stage.querySelectorAll<StubTerminal>("uterm-terminal"), (el) => el.config.title)).toEqual([
      "user-a",
      "user-b",
    ]);
    expect(stage.querySelector<HTMLElement>(".pane-term")?.dataset.label).toBe("Go · June");
  });
  it("rejects broken or unavailable sources before disconnecting anything", () => {
    const stage = document.getElementById("panels-stage") as HTMLElement;
    const page = new PanelsPage(stage, "?vnc=a~b~c");
    const initial = stage.firstElementChild;
    for (const bad of [
      "{",
      "null",
      '{"version":1,"layout":{"pane":"terminal","slot":1,"label":"a"}}',
      page.exportLayout().replace('"ratio": 0.5', '"ratio": 4'),
    ]) {
      expect(() => page.restoreLayout(bad)).toThrow();
      expect(stage.firstElementChild).toBe(initial);
    }
    expect(vncHandles[0]?.disconnect).not.toHaveBeenCalled();
  });
});

it("keeps all views connected across splits in a terminal-only exhibit", () => {
  const stage = document.getElementById("panels-stage") as HTMLElement;
  const page = new PanelsPage(stage, "?term=lab&fill=terminal");
  page.nautilus();
  page.splitPane((stage.querySelector(".pane") as HTMLElement).dataset.leaf as string);
  expect(stage.querySelectorAll("uterm-terminal")).toHaveLength(5);
  expect(attachVnc).not.toHaveBeenCalled();
  const saved = page.exportLayout();
  page.restoreLayout(saved);
  expect(stage.querySelectorAll("uterm-terminal")).toHaveLength(5);
  expect(page.exportLayout()).toBe(saved);
});

it("follows only participants who share a viewport and preserves focus across motion", () => {
  const stage = document.getElementById("panels-stage") as HTMLElement;
  new PanelsPage(stage, "?term=lab");
  const terminal = Object.assign(stage.querySelector("uterm-terminal")!, {
    moveViewport: vi.fn(),
    viewport: () => ({ top: 80, rows: 20, total: 100 }),
  });
  const receive = terminal.config.onPresenceMessage!;
  receive({
    type: "presence_sync",
    your_id: "x",
    users: [
      { user_id: "x", name: "Me", scroll_range: [0.1, 0.3] },
      { user_id: "y", name: "Jo", scroll_range: [0.2, 0.4] },
      { user_id: "z", name: "Sam" },
    ],
  });
  const buttons = stage.querySelectorAll<HTMLButtonElement>(".pane-people button");
  expect(buttons).toHaveLength(1);
  const follow = buttons[0]!;
  expect(follow.title).toContain("Jo");
  follow.focus();
  follow.click();
  expect(terminal.moveViewport).toHaveBeenCalledWith(20);
  receive({ type: "presence_update", user_id: "y", scroll_range: [0.4, 0.6] });
  expect(document.activeElement).toBe(follow);
  expect(terminal.moveViewport).toHaveBeenCalledWith(40);
  receive({ type: "presence_update", user_id: "y", scroll_range: [0, 0] });
  expect(stage.querySelector(".pane-people button")).toBeNull();
  follow.click();
  expect(terminal.moveViewport).toHaveBeenCalledTimes(2);
});

it("suggests another layout when a desktop slot is missing and disables closing the final pane", () => {
  const stage = document.getElementById("panels-stage")!;
  const layouts = document.createElement("button");
  layouts.id = "layouts";
  const choose = vi.fn();
  layouts.onclick = choose;
  document.body.append(layouts);
  new PanelsPage(stage, "?term=lab");
  stage.querySelector<HTMLButtonElement>(".empty-source button")!.click();
  expect(choose).toHaveBeenCalledOnce();
  stage.querySelector<HTMLButtonElement>(".pane-vnc .pane-close")!.click();
  expect(stage.querySelector<HTMLButtonElement>(".pane-close")!.disabled).toBe(true);
});

it.each(["gamma,alpha,beta", "delta,beta,alpha,gamma"])("opens all ordered dashboard terminals for %s", (pool) => {
  const stage = document.getElementById("panels-stage") as HTMLElement;
  const page = new PanelsPage(stage, `?term=${pool}&fill=terminal&arrange=grid`);
  const names = pool.split(",");
  expect(page.leafCount).toBe(names.length);
  const terminals = Array.from(stage.querySelectorAll<StubTerminal>("uterm-terminal"));
  expect(terminals.map((term) => term.config.wsUrl)).toEqual(names.map((id) => `/ws/browser/${id}/term`));
  expect(attachVnc).not.toHaveBeenCalled();
});

it("keeps existing multi-source links at two panes until a grid is requested", () => {
  const stage = document.getElementById("panels-stage") as HTMLElement;
  const page = new PanelsPage(stage, "?term=alpha,beta,gamma&fill=terminal");
  expect(page.leafCount).toBe(2);
});
