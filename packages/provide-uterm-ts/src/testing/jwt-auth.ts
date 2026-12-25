//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The `[auth]` settings that `jwt` mode does not start without. */

export const JWT_SECRET = "uterm-test-secret-32-byte-minimum-key"; // pragma: allowlist secret

export const JWT_AUTH = {
  mode: "jwt",
  jwt_public_key_pem: JWT_SECRET,
  worker_bearer_token: "uterm-test-worker-32-byte-minimum-token", // pragma: allowlist secret
} as const;
