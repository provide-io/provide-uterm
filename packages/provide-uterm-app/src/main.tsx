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

const rootEl = document.getElementById("app-root");
if (!rootEl) throw new Error("Missing #app-root");

const bootstrap = readBootstrap();

createRoot(rootEl).render(
  <StrictMode>
    <App bootstrap={bootstrap} />
  </StrictMode>,
);
