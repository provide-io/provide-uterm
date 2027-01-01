//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import {
  App,
  type AppBootstrap,
  type HijackHostProps,
  type ReplayPageProps,
  type SessionPageProps,
  type TerminalHostProps,
  applyThemeTokens,
  createUtermExtensionRegistry,
} from "provide-uterm-app";
import "provide-uterm-app/styles/tokens.css";
import {
  TerminalElement,
  UtermSessionElement,
  registerUtermElements,
} from "provide-uterm-frontend";
import { xterm } from "provide-uterm-frontend/xterm";
import "@xterm/xterm/css/xterm.css";
import stylesheet from "@xterm/xterm/css/xterm.css?inline";
import "provide-uterm-frontend/terminal.css";
import { DeckMux } from "provide-uterm-frontend/deckmux";
import { createRoot } from "react-dom/client";

const bootstrap: AppBootstrap = {
  page_kind: "consumer-reports",
  title: "Consumer Reports",
  app_path: "/",
  assets_path: "/assets",
};
const registry = createUtermExtensionRegistry();
registry.register({
  id: "fixture",
  pages: [{ kind: "consumer-reports", component: ({ bootstrap: page }) => <h1>{page.title}</h1> }],
});
applyThemeTokens(document.documentElement, { "--bg-primary": "#010203" });
registerUtermElements();

const exportedContracts: [
  typeof DeckMux,
  typeof TerminalElement,
  typeof UtermSessionElement,
  SessionPageProps | null,
  ReplayPageProps | null,
  TerminalHostProps | null,
  HijackHostProps | null,
] = [DeckMux, TerminalElement, UtermSessionElement, null, null, null, null];
void exportedContracts;

createRoot(document.getElementById("root")!).render(
  <App bootstrap={bootstrap} extensions={registry} />,
);

// No script tags, WebSocket or remote fonts. Write into the packaged element
// directly so the browser check can inspect xterm's real cell geometry.
const terminal = document.createElement("uterm-terminal");
terminal.style.cssText = "display:block;width:320px;height:260px";
terminal.xterm = xterm;
terminal.sizing.setGrid(120, 30);
document.body.append(terminal);
terminal.writeData("MODULE TERMINAL");

const session = document.createElement("uterm-session");
session.xterm = { ...xterm, stylesheet };
session.chromeless = true;
document.body.append(session);
