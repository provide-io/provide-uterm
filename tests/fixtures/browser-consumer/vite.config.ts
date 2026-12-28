//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { defineConfig } from "vite";

// Installed Lit sources also need the decorator and field semantics of the
// frontend package. Vite does not apply our tsconfig to node_modules.
export default defineConfig({
  oxc: {
    decorator: { legacy: true },
    assumptions: { setPublicClassFields: true },
  },
});
