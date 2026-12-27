//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The pages, byte for byte those of the reference. */

import { describe, expect, it } from "vitest";
import { coerceServerConfig, SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { bootstrapTag, type PageKind, renderPage, terminalPage, type UiSettings } from "./page-html.ts";

const { pages: PAGES, terminal: TERMINALS } = loadGolden<{
  pages: {
    kind: PageKind;
    title: string;
    gateway: boolean;
    ui: object;
    vite: unknown;
    vanilla: unknown;
    html: string;
  }[];
  terminal: { title: string; assets: string; path: string; ui: object; vanilla: unknown; html: string | null }[];
}>("pages_golden.json");
const { page_bootstrap: ELEMENTS } = loadGolden<{ page_bootstrap: { title: string; element: string }[] }>(
  "security_output_golden.json",
);

const DEFAULTS = SERVER_CONFIG_DEFAULTS.ui as UiSettings;

describe("a page", () => {
  it("replays every row", () => expect([PAGES.length, ELEMENTS.length]).toEqual([92, 5]));

  it.each(PAGES.map((row, index) => [index, row.kind, row.title, row] as const))(
    "is the reference's: %i, %s of %j",
    (_index, kind, title, { gateway: sshKeys, ui, vite, vanilla, html }) => {
      const settings = coerceServerConfig({ ui: { ...DEFAULTS, ...ui } }).ui as UiSettings;
      const sessionId = ["dashboard", "connect", "ssh-keys"].includes(kind) ? undefined : "s-1";
      expect(renderPage({ kind, title, sessionId, shareRole: undefined, sshKeys }, settings, { vite, vanilla })).toBe(
        html,
      );
    },
  );

  it("ignores a non-object manifest entry even if it has a file property", () => {
    const entry = Object.assign(() => {}, { file: "bogus.js" });
    const vanilla = { "src/terminal.ts": entry };
    expect(terminalPage("Lab", "/assets", "/ws", DEFAULTS, { vanilla })).toBeUndefined();
  });

  it("says as whom somebody is here who followed a share link", () => {
    const page = { kind: "session", title: "Lab", sessionId: "s-1", shareRole: "viewer", sshKeys: true } as const;
    const rendered = renderPage(page, DEFAULTS, { vite: undefined, vanilla: undefined });
    expect(rendered).toContain('"share_role": "viewer"}');
    expect(rendered).not.toContain('"ssh_keys"');
  });
});

describe("the page of a bare terminal", () => {
  it("replays every row", () => expect(TERMINALS).toHaveLength(11));

  it.each(TERMINALS.map((row, index) => [index, row] as const))(
    "is the reference's: %i",
    (_index, { title, assets, path, ui, vanilla, html }) => {
      expect(terminalPage(title, assets, path, { ...DEFAULTS, ...ui }, { vanilla }) ?? null).toBe(html);
    },
  );
});

describe("the data of a page", () => {
  it.each(ELEMENTS)("stays in its element: $title", ({ title, element }) => {
    expect(bootstrapTag({ title })).toBe(element);
  });
});
