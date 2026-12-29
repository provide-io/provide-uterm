//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Logging in with an SSH key: what a gateway says, and which keys there are.
 *
 * The design is `docs/decisions/ard-ssh-gateway-login.md`. The server and the gateway
 * both use this, so nothing here knows either of them.
 */

export * from "./key-text.ts";
export * from "./pass.ts";
export * from "./pass-text.ts";
