//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the settings about logins and their capture do. */

import { statSync } from "node:fs";
import { join } from "node:path";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { session } from "./recording-setting-probes.ts";

/** The probes, which keep what they have to in `folder`. */
export const captureProbes = (folder: string): Record<string, () => AuthProbe> => ({
  "pam.capture_socket_mode": () => {
    const path = join(folder, "mode.sock");
    return {
      // Whatever the session says of it: that is not for a session to widen.
      given: session({ connector_type: "pty_capture", connector_config: { socket_path: path, socket_mode: 0o666 } }),
      set: { pam: { capture_socket_mode: 0o660 } },
      ask: async ({ runtimes }) => {
        await runtimes.startAutoStart();
        return statSync(path).mode & 0o777;
      },
      answers: [0o600, 0o660],
    };
  },
});
