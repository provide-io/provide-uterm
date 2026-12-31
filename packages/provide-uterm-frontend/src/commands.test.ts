//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mountCommands } from "./commands.js";

function key(target: EventTarget, value: string, ctrlKey = false) {
  const event = new KeyboardEvent("keydown", { key: value, ctrlKey, bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  return event.defaultPrevented;
}
function find(query: string) {
  const input = document.querySelector<HTMLInputElement>(".ut-palette input")!;
  input.value = query;
  input.dispatchEvent(new Event("input"));
  return input;
}
describe("Find an action", () => {
  let cleanup: () => void;
  beforeEach(() => {
    document.body.replaceChildren();
    vi.spyOn(Element.prototype, "getClientRects").mockReturnValue([{}] as DOMRectList);
    Object.assign(HTMLElement.prototype, { scrollIntoView: vi.fn() });
    Object.assign(HTMLDialogElement.prototype, {
      showModal(this: HTMLDialogElement) { this.open = true; },
      close(this: HTMLDialogElement) { this.open = false; },
    });
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    localStorage.clear();
    delete document.documentElement.dataset.utTheme;
    document.body.replaceChildren();
  });

  it("finds synonyms, wraps selection and remembers interface colors", () => {
    localStorage.setItem("uterm.interface.theme", "system");
    cleanup = mountCommands(document.body, [{ label: "Connect", terms: "ssh machine", href: "#connect" }]);
    expect(document.documentElement.dataset.utTheme).toBe("system");
    expect(key(document, "k", true)).toBe(true);
    const input = find("machine ssh");
    expect(document.getElementById("ut-options")?.textContent).toBe("Connect");
    key(input, "Enter");
    expect(window.location.hash).toBe("#connect");
    key(document, "k", true);
    find("theme");
    key(input, "ArrowDown");
    key(input, "ArrowUp");
    key(input, "ArrowUp");
    expect(input.getAttribute("aria-activedescendant")).toBe("ut-option-3");
    key(input, "Enter");
    expect(localStorage.getItem("uterm.interface.theme")).toBe("contrast");
  });

  it("rechecks a control at activation, including in a session shadow root", () => {
    const session = document.createElement("uterm-session");
    document.body.append(session);
    const root = session.attachShadow({ mode: "open" });
    const button = document.createElement("button");
    button.id = "release";
    root.append(button);
    const click = vi.fn();
    button.onclick = click;
    cleanup = mountCommands(document.body);
    key(document, "k", true);
    const input = find("give back");
    button.disabled = true;
    key(input, "Enter");
    expect(click).not.toHaveBeenCalled();
    key(document, "k", true);
    find("release");
    expect(document.getElementById("ut-options")?.textContent).toContain("No actions");
    key(input, "Enter");
    button.disabled = false;
    find("release");
    document.getElementById("ut-option-0")!.click();
    expect(click).toHaveBeenCalledTimes(1);
  });

  it("offers only the currently enabled analysis and mode actions", () => {
    const session = document.createElement("uterm-session");
    const analyze = document.createElement("button");
    analyze.id = "analyze";
    session.attachShadow({ mode: "open" }).append(analyze);
    const mode = document.createElement("button");
    mode.dataset.command = "Who can type? · One at a time";
    document.body.append(session, mode);
    analyze.onclick = vi.fn();
    mode.onclick = vi.fn();
    cleanup = mountCommands(document.body);
    key(document, "k", true);
    key(find("analyze"), "Enter");
    expect(analyze.onclick).toHaveBeenCalledOnce();
    key(document, "k", true);
    mode.disabled = true;
    find("who can type");
    expect(document.getElementById("ut-options")?.textContent).toContain("No actions");
    mode.disabled = false;
    key(find("who can type"), "Enter");
    expect(mode.onclick).toHaveBeenCalledOnce();
  });

  it("ignores terminal shortcuts, handles empty hosts and tears down listeners", () => {
    mountCommands(null)();
    const area = document.createElement("textarea");
    const link = document.createElement("button");
    link.dataset.command = "Open <client>";
    document.body.append(area, link);
    cleanup = mountCommands(document.body);
    expect(key(area, "k", true)).toBe(false);
    expect(key(document, "k", true)).toBe(true);
    expect(key(document, "k", true)).toBe(false);
    const input = find("client");
    expect(document.getElementById("ut-option-0")?.textContent).toBe("Open <client>");
    expect(key(input, "x")).toBe(false);
    find("nonsense");
    key(input, "ArrowDown");
    cleanup();
    expect(key(document, "k", true)).toBe(false);
    expect(document.querySelector("dialog")).toBeNull();
  });
});
