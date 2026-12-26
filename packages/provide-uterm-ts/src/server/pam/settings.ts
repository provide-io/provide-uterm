//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `[pam]`, as the schema reads it. */
export interface PamSettings {
  notify_socket: string | null;
  mode: "notify" | "capture";
  auto_session: boolean;
  auto_session_command: string;
  relay_url: string | null;
  relay_token: string | null;
  capture_socket_dir: string | null;
  capture_owner: "pam_user" | "hook" | "none";
  capture_owner_hook_url: string | null;
  capture_owner_hook_secret: string | null;
  capture_owner_hook_timeout_s: number;
  tenant_id: string | null;
}
