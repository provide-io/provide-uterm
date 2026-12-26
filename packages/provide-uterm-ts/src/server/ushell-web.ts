//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `security.ushell_block_private_addresses`: where the commands of `ushell` may go.
 *
 * Port of `provide.uterm.server.ushell_web`. The shell makes its requests
 * itself, with the server's own reach. With the setting on, each one, that of a
 * redirect too, passes the guard of the webhooks instead
 * (`conformance/EGRESS_GUARD.md`, section 8): it goes to the addresses that were
 * checked, or through `security.egress_proxy_url`.
 */

import { failureText, type OutboundWay, webhookDeliveryRoute } from "../egress/index.ts";
import { RequestError, type Send, USER_AGENT } from "../shell/web.ts";

/** What is said of every request that may not be made, whatever the reason. */
const REFUSED = "the address is internal or cannot be found (security.ushell_block_private_addresses)";

/** What makes the requests of `ushell`, unless the shell goes wherever it is told. */
export function ushellSend(blocks: boolean, way: OutboundWay): Send | undefined {
  if (!blocks) {
    return undefined;
  }
  const { egressProxyUrl, resolve, dial, ca } = way;
  return async ({ method, url, body, maxBytes, timeoutS, signal }) => {
    const route = await webhookDeliveryRoute(url, { egressProxyUrl, resolve });
    if (route === undefined) {
      throw new RequestError(REFUSED);
    }
    const { sendAlongRoute } = await import("../egress/send.ts");
    const headers = { "User-Agent": USER_AGENT, "Accept-Encoding": "identity" };
    try {
      const answer = await sendAlongRoute({
        ...{ method, url, body, route, headers, timeoutS, signal, dial, ca },
        readUpTo: maxBytes,
      });
      return { status: answer.status, body: answer.body, more: answer.more, location: answer.headers.location };
    } catch (error) {
      throw new RequestError(failureText(error, url));
    }
  };
}
