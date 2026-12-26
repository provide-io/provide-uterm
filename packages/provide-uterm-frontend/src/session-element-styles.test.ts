//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, describe, expect, it } from "vitest";
import { registerUtermSessionElement, type UtermSessionElement } from "./session-element.js";

registerUtermSessionElement();

// That the styles reach the terminal is seen in a real browser, in
// packages/provide-uterm/tests/playwright/test_terminal_styles.py.

afterEach(() => {
  document.head.replaceChildren();
  document.body.replaceChildren();
});

async function linksOf(head: string): Promise<string[]> {
  document.head.innerHTML = head;
  const element = document.createElement("uterm-session") as UtermSessionElement;
  document.body.append(element);
  await element.updateComplete;
  return Array.from(element.shadowRoot?.querySelectorAll("link") ?? [], (link) => link.outerHTML);
}

describe("the stylesheet of xterm.js in <uterm-session>", () => {
  it("is the page's, with its version, its hash and its origin", async () => {
    const xterm =
      '<link rel="stylesheet" href="https://cdn.example/xterm@1.2.3/css/xterm.css" integrity="sha384-a" crossorigin="anonymous">';
    const others = '<link rel="stylesheet" href="/assets/hijack.css"><link rel="preload" href="/css/xterm.css">';
    expect(await linksOf(others + xterm)).toEqual([xterm]);
  });

  it("is not there when the page loads no xterm.js", async () => {
    expect(await linksOf('<link rel="stylesheet" href="/assets/hijack.css">')).toEqual([]);
  });
});
