//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import type { XtermRuntime } from "./xterm-runtime.js";

/** Opt in to the host application's xterm.js modules, without any window globals. */
export const xterm: XtermRuntime = { Terminal, FitAddon };
