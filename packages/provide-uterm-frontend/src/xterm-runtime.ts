//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { XTerminal } from "./hijack-codec.js";
import type { XtermTerminal, FitAddonInstance } from "./terminal-element.js";

/** Import from @xterm/xterm and @xterm/addon-fit, then set on each element before mounting. */
export interface XtermRuntime {
  Terminal: new (options: Record<string, unknown>) => XTerminal & XtermTerminal;
  FitAddon: new () => FitAddonInstance;
  /** Trusted xterm.css text for the session element's shadow root. */
  stylesheet?: string;
}
