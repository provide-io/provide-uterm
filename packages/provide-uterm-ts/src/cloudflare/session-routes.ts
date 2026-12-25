//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session's object answers over HTTP.
 *
 * Port of `provide.uterm.cloudflare.api.http_routes`.
 */

import { handleHijackRequest } from "./hijack-routes.ts";
import { Refusal, type SessionRequest } from "./session-access.ts";

/** Answer somebody who was let in, and whose request is no other site's. */
export async function handleSessionRequest(asked: SessionRequest): Promise<Response> {
  try {
    return await handleHijackRequest(asked);
  } catch (error) {
    if (error instanceof Refusal) {
      return error.response;
    }
    throw error;
  }
}
