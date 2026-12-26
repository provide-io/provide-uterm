//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The HTML of the pages.
 *
 * Port of the Python module `provide.uterm.server.ui`. Each page is a shell
 * that loads the frontend and hands it what it needs to know as JSON.
 */

import { pyJsonDumps, pyStr } from "../pycompat/index.ts";

/** Which page. */
export type PageKind = "dashboard" | "connect" | "session" | "operator" | "replay" | "inspect" | "ssh-keys";

/** The section `[ui]` of the configuration. */
export interface UiSettings {
  app_path: string;
  assets_path: string;
  xterm_cdn: string;
  fitaddon_cdn: string;
  fonts_cdn: string;
  xterm_cdn_integrity: string;
  fitaddon_cdn_integrity: string;
}

/** What the frontend's build made: its two manifests, as far as they are there. */
export interface FrontendBuild {
  vite: unknown;
  vanilla: unknown;
}

/** One page. */
export interface Page {
  kind: PageKind;
  title: string;
  /** The session it shows, when it is a page of one. */
  sessionId: string | undefined;
  /** What the share link it was reached with makes of its reader. */
  shareRole: string | undefined;
  /** Whether the server has a page of SSH keys, to which the dashboard leads. */
  sshKeys: boolean;
}

/** The entry of the React application in its manifest. */
const REACT_ENTRY = "src/main.tsx";
/** The entry of the script of a page without it, and that script's name when nothing says. */
const PLAIN_ENTRY = "src/hijack.ts";
const PLAIN_SCRIPT = "hijack.js";
/** The entry of the script of a bare terminal, and that of the page whose styles it has. */
const TERMINAL_ENTRY = "src/terminal.ts";
const TERMINAL_PAGE = "terminal.html";

const NOSCRIPT =
  "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>";

const ENTITIES: Readonly<Record<string, string>> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#x27;",
};

/** Python's `html.escape`. */
function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (one) => ENTITIES[one] as string);
}

/** The prefix a path is joined to: the root is nothing. */
export function mountPrefix(path: string): string {
  return path === "/" ? "" : path;
}

/** An entry of a manifest, when there is one that can be read. */
function entryOf(manifest: unknown, name: string): Readonly<Record<string, unknown>> | undefined {
  const entry = (manifest as Record<string, unknown> | null | undefined)?.[name];
  return typeof entry === "object" && entry !== null ? (entry as Record<string, unknown>) : undefined;
}

const scriptTag = (assets: string, name: string) =>
  `<script type='module' src='${escapeHtml(assets)}/${escapeHtml(name)}'></script>`;

/** What loads the styles of an entry of a manifest. */
function styleTags(css: unknown, assets: string): string {
  return (Array.isArray(css) ? css : [])
    .map((name) => `<link rel='stylesheet' href='${escapeHtml(assets)}/${escapeHtml(pyStr(name))}'>`)
    .join("");
}

/** What loads the React application, or nothing without a build of it. */
function reactTags(manifest: unknown, assets: string): string {
  const { css, file } = entryOf(manifest, REACT_ENTRY) ?? {};
  return styleTags(css, assets) + (file ? scriptTag(assets, pyStr(file)) : "");
}

/**
 * What a page loads from elsewhere: xterm.js, its add-on and the font.
 *
 * With a hash the browser does not run a script that was tampered with, and
 * with it goes everything the page's cookies may do.
 */
function cdnTags(ui: UiSettings): string {
  const script = (base: string, file: string, integrity: string) =>
    base === ""
      ? ""
      : `<script src='${escapeHtml(base)}/lib/${file}'${
          integrity === "" ? "" : ` integrity='${escapeHtml(integrity)}' crossorigin='anonymous'`
        }></script>`;
  return [
    ui.xterm_cdn === "" ? "" : `<link rel='stylesheet' href='${escapeHtml(ui.xterm_cdn)}/css/xterm.css'>`,
    ui.fonts_cdn === "" ? "" : `<link href='${escapeHtml(ui.fonts_cdn)}' rel='stylesheet'>`,
    script(ui.xterm_cdn, "xterm.js", ui.xterm_cdn_integrity),
    script(ui.fitaddon_cdn, "addon-fit.js", ui.fitaddon_cdn_integrity),
  ].join("");
}

/**
 * `data` as JSON that can stand in a page.
 *
 * It has a `<` in strings only, where the escape means the same, and without
 * one the text can neither end its element nor open another.
 */
function pageJson(data: Readonly<Record<string, unknown>>): string {
  return pyJsonDumps(data, { sortKeys: false, separators: [", ", ": "] }).replaceAll("<", "\\u003c");
}

/** What the page is told. */
export function bootstrapTag(data: Readonly<Record<string, unknown>>): string {
  return `<script type='application/json' id='app-bootstrap'>${pageJson(data)}</script>`;
}

/** The side of the interface a page belongs to. */
export function surfaceOf(kind: PageKind): "user" | "operator" {
  return kind === "session" ? "user" : "operator";
}

/** The whole of a page. */
export function renderPage(page: Page, ui: UiSettings, build: FrontendBuild): string {
  const { kind, title, sessionId, shareRole, sshKeys } = page;
  const react = reactTags(build.vite, ui.assets_path);
  // The React application defines the elements of the other script itself, and
  // defining them twice would break the page.
  const plain = react === "" && (kind === "session" || kind === "operator");
  const { file = PLAIN_SCRIPT } = entryOf(build.vanilla, PLAIN_ENTRY) ?? {};
  const data = {
    page_kind: kind,
    title,
    app_path: mountPrefix(ui.app_path),
    assets_path: ui.assets_path,
    ...(kind === "dashboard" && sshKeys && { ssh_keys: true }),
    ...(sessionId !== undefined && {
      session_id: sessionId,
      surface: surfaceOf(kind),
      share_role: shareRole ?? null,
    }),
  };
  return [
    "<!DOCTYPE html><html><head><meta charset='UTF-8'>",
    "<meta name='viewport' content='width=device-width, initial-scale=1.0'>",
    `<title>${escapeHtml(kind === "replay" ? `${title} Replay` : title)}</title>`,
    // What runs in the page of the keys can open the server to somebody else for
    // good, so it loads nothing from another host. It shows no terminal either.
    kind === "ssh-keys" ? "" : cdnTags(ui),
    plain ? scriptTag(ui.assets_path, pyStr(file)) : "",
    react,
    "<body>",
    plain ? "<uterm-session id='app-root'></uterm-session>" : "<div id='app-root'></div>",
    NOSCRIPT,
    bootstrapTag(data),
    "</body></html>",
  ].join("");
}

/**
 * The page of a bare terminal on the socket at `wsPath`.
 *
 * For whoever has a socket and no server around it.
 *
 * @returns Nothing when the build has no terminal: the names of its files are its own.
 */
export function terminalPage(
  title: string,
  assets: string,
  wsPath: string,
  ui: UiSettings,
  { vanilla }: Pick<FrontendBuild, "vanilla">,
): string | undefined {
  const { file } = entryOf(vanilla, TERMINAL_ENTRY) ?? {};
  if (file === undefined) {
    return undefined;
  }
  return [
    "<!DOCTYPE html><html lang='en'><head><meta charset='UTF-8'>",
    "<meta name='viewport' content='width=device-width, initial-scale=1.0, maximum-scale=1.0'>",
    `<title>${escapeHtml(title)}</title>`,
    styleTags(entryOf(vanilla, TERMINAL_PAGE)?.css, assets),
    cdnTags(ui),
    scriptTag(assets, pyStr(file)),
    "</head><body><div id='app'></div><script type='module'>",
    "await customElements.whenDefined('uterm-terminal');",
    "const terminal = document.createElement('uterm-terminal');",
    `terminal.config = ${pageJson({ wsUrl: wsPath, title })};`,
    "document.getElementById('app').appendChild(terminal);",
    "window.demoTerminal = terminal;",
    "terminal.connect();",
    "</script></body></html>",
  ].join("");
}
