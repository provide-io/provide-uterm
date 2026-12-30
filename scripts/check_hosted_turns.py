#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise the operator UI on the same PTY and two browser identities as Panels."""

from __future__ import annotations

import re
from typing import TYPE_CHECKING
from urllib.parse import urljoin

from playwright.sync_api import expect

if TYPE_CHECKING:
    from playwright.sync_api import Page


def check_hosted_turns(a: Page, b: Page) -> None:
    """Check a phone and a desktop exchanging real scroll positions and turns."""
    b.set_viewport_size({"width": 390, "height": 850})
    for page in (a, b):
        page.goto(urljoin(page.url, "/app/operator/check"))
        expect(page.get_by_text("Connected", exact=True)).to_be_visible()
    for page in (a, b):
        expect(page.locator(".dm-avatar-wrap")).to_have_count(2)

    controls = b.get_by_role("button", name="Controls", exact=True)
    controls.click()
    expect(b.get_by_role("button", name="One at a time")).to_be_visible()
    controls.click()
    expect(b.get_by_role("button", name="One at a time")).to_be_hidden()

    a.locator("uterm-session").evaluate("e => e.terminal.focus()")
    a.keyboard.insert_text("hosted")
    a.keyboard.press("Enter")
    for page in (a, b):
        page.wait_for_function("""() => {
          const t = document.querySelector('uterm-session').terminal;
          const buf = t.buffer.active;
          return buf.viewportY > 0 && buf.getLine(buf.length - 2)?.translateToString().includes('done-hosted');
        }""")

    # A late PTY size report can still reflow the last line after it appears.
    # Wait for a stable buffer and fitted rows before choosing a fractional row.
    for page in (a, b):
        page.evaluate("""async () => {
          await document.fonts.ready;
          const t = document.querySelector('uterm-session').terminal;
          const snapshot = () => [t.cols, t.rows, t.buffer.active.length, t.buffer.active.viewportY].join();
          let last = snapshot(), since = performance.now();
          for (let i = 0; i < 120; ++i) {
            await new Promise(requestAnimationFrame);
            const now = snapshot();
            if (last !== now) { last = now; since = performance.now(); }
            if (performance.now() - since >= 200) return;
          }
          throw new Error("Terminal size did not settle");
        }""")

    # The two screens can have different scrollback lengths. Wait for the
    # peer's viewport marker to move before opening the participant menu.
    a.locator("uterm-session").evaluate("e => e.terminal.scrollToLine(Math.round(e.terminal.buffer.active.length / 4))")
    marker = b.locator(".dm-edge-track [data-user-id]").filter(has_text="jules")
    expect(marker).to_have_attribute("style", re.compile(r"top:\s*2[4-6](?:\.\d+)?%"))
    b.locator('.dm-avatar-wrap[title*="jules"]').click()
    b.get_by_text("Jump to view", exact=True).click()
    b.wait_for_function("""() => {
      const buffer = document.querySelector('uterm-session').terminal.buffer.active;
      return Math.abs(buffer.viewportY - buffer.length / 4) <= 2;
    }""")

    b.locator('.dm-avatar-wrap[title*="jules"]').click()
    b.get_by_text("Follow view", exact=True).click()
    expect(b.get_by_text("Following jules", exact=True)).to_be_visible()
    a.locator("uterm-session").evaluate("e => e.terminal.scrollToLine(Math.round(e.terminal.buffer.active.length / 8))")
    b.wait_for_function("""() => {
      const buffer = document.querySelector('uterm-session').terminal.buffer.active;
      return Math.abs(buffer.viewportY - buffer.length / 8) <= 2;
    }""")
    b.locator("#returnlive").click()
    expect(b.get_by_text("Following jules", exact=True)).to_be_hidden()
    b.wait_for_function("""() => {
      const buffer = document.querySelector('uterm-session').terminal.buffer.active;
      return buffer.viewportY === buffer.baseY;
    }""")

    me = b.locator('.dm-avatar-wrap[title*="lee"]')
    me.click()
    b.get_by_text("Take turn", exact=True).click()
    for page in (a, b):
        expect(page.locator('.dm-avatar-wrap--owner[title*="lee"]')).to_be_visible()
    me.click()
    b.get_by_text("Release turn", exact=True).click()
    for page in (a, b):
        expect(page.locator(".dm-avatar-wrap--owner")).to_have_count(0)
        expect(page.get_by_text("rate_limited", exact=False)).to_have_count(0)
