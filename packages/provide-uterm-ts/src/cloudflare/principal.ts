//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who a request is from, by the token it carries.
 *
 * Port of `_require_jwt` from `provide.uterm.cloudflare.entry.auth` and of
 * `resolve_principal` from `provide.uterm.cloudflare.do.session_runtime.auth`,
 * which answer alike.
 */

import type { JwtConfig } from "./config.ts";
import { jsonResponse } from "./http.ts";
import { extractBearerOrCookie, JwtValidationError, type Principal } from "./jwt.ts";
import { decodeJwt } from "./jwt-verify.ts";

/** Who is asking, or what to answer somebody who is nobody. */
export type Admission =
  | { readonly principal: Principal; readonly refusal?: never }
  | { readonly principal?: never; readonly refusal: Response };

const refuse = (body: Record<string, string>): Admission => ({ refusal: jsonResponse(body, 401) });

/**
 * The caller, or the answer for one who is nobody.
 *
 * Only a token that is not good is a 401. That the keys could not be had for
 * another reason is thrown, and nobody is let in for it.
 */
export async function requirePrincipal(request: Request, config: JwtConfig): Promise<Admission> {
  const token = extractBearerOrCookie(request);
  if (token === undefined) {
    return refuse({ error: "authentication required" });
  }
  try {
    return { principal: await decodeJwt(token, config) };
  } catch (error) {
    if (error instanceof JwtValidationError) {
      return refuse({ error: "invalid token", detail: error.message });
    }
    throw error;
  }
}
