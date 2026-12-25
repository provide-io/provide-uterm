//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The pages, byte for byte those of the reference. */

import { describe, expect, it } from "vitest";
import { coerceServerConfig, SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { bootstrapTag, type PageKind, renderPage, type UiSettings } from "./page-html.ts";

const { pages: PAGES } = loadGolden<{
  pages: { kind: PageKind; title: string; ui: object; vite: unknown; vanilla: unknown; html: string }[];
}>("pages_golden.json");
const { page_bootstrap: ELEMENTS } = loadGolden<{ page_bootstrap: { title: string; element: string }[] }>(
  "security_output_golden.json",
);

const DEFAULTS = SERVER_CONFIG_DEFAULTS.ui as UiSettings;

describe("a page", () => {
  it("replays every row", () => expect([PAGES.length, ELEMENTS.length]).toEqual([76, 5]));

  it.each(PAGES.map((row, index) => [index, row.kind, row.title, row] as const))(
    "is the reference's: %i, %s of %j",
    (_index, kind, title, { ui, vite, vanilla, html }) => {
      const settings = coerceServerConfig({ ui: { ...DEFAULTS, ...ui } }).ui as UiSettings;
      const sessionId = kind === "dashboard" || kind === "connect" ? undefined : "s-1";
      expect(renderPage({ kind, title, sessionId, shareRole: undefined }, settings, { vite, vanilla })).toBe(html);
    },
  );

  it("says as whom somebody is here who followed a share link", () => {
    const page = { kind: "session", title: "Lab", sessionId: "s-1", shareRole: "viewer" } as const;
    expect(renderPage(page, DEFAULTS, { vite: undefined, vanilla: undefined })).toContain('"share_role": "viewer"}');
  });
});

describe("the data of a page", () => {
  it.each(ELEMENTS)("stays in its element: $title", ({ title, element }) => {
    expect(bootstrapTag({ title })).toBe(element);
  });
});
