//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A Worker that posts a webhook wherever it is told to.
 *
 * The one that is deployed takes https and public hosts only, so it cannot be
 * made to reach a receiver of this machine. This has what is behind that check
 * run in workerd all the same.
 */

import { postWebhook } from "../../cloudflare/webhook-delivery.ts";

export { SessionRuntime } from "../../cloudflare/entry.ts";

export default {
  async fetch(request: Request): Promise<Response> {
    const { url, body, secret } = (await request.json()) as { url: string; body: string; secret?: string };
    return Response.json({ problem: (await postWebhook(url, body, secret)) ?? null });
  },
};
