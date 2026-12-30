//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { setupTelemetry } from "@provide-io/telemetry";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { readBootstrap } from "./bootstrap";
import "./styles/tokens.css";

setupTelemetry({ serviceName: "provide-uterm-app", captureToWindow: false });

if (!document.documentElement.lang) document.documentElement.lang = "en";

const rootEl = document.getElementById("app-root");
if (!rootEl) throw new Error("Missing #app-root");

const bootstrap = readBootstrap();

// Preserve configured titles. Give tabs using the server default a readable label.
if (document.title === "provide-uterm-server" || document.title === "uTerm") {
  const view = bootstrap.page_kind.replace(/-/g, " ");
  document.title = `uTerm · ${view.charAt(0).toUpperCase()}${view.slice(1)}`;
}

createRoot(rootEl).render(
  <StrictMode>
    <App bootstrap={bootstrap} />
  </StrictMode>,
);
