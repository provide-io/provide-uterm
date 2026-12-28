//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Shared by the server config and the portable capture codec. Keep this
// module free of the Node filesystem dependencies in defaults.ts.
export const PAM_MODE = "notify";
export const PAM_AUTO_SESSION_COMMAND = "/bin/bash";
export const PAM_CAPTURE_OWNER = "pam_user";
export const PAM_CAPTURE_OWNER_HOOK_TIMEOUT_S = 1;
export const OWNER_ONLY_CAPTURE_SOCKET_MODE = 0o600;
export const OWNER_AND_GROUP_CAPTURE_SOCKET_MODE = 0o660;
export const PREVIOUS_KEEP_DAYS = 0;
export const PREVIOUS_SCROLLBACK_LINES = 1000;
export const MAX_PREVIOUS_KEEP_DAYS = 3650;
export const MAX_PREVIOUS_SCROLLBACK_LINES = 10000;
