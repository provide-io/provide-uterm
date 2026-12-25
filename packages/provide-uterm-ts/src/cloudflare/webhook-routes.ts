//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Registering webhooks for a session's events.
 *
 * Port of `route_webhooks` from `provide.uterm.cloudflare.do._webhooks`.
 *
 * To register one is to send what the session shows somewhere else, so it
 * takes more than being allowed to look on.
 */

import { displayUrl } from "../egress/display-url.ts";
import { compileFilter } from "./guards.ts";
import { jsonResponse } from "./http.ts";
import { Refusal, readPayload, requireChange, type SessionHandler } from "./session-access.ts";
import type { WebhookRecord } from "./store.ts";
import { encryptSecret } from "./webhook-crypto.ts";
import { MAX_WEBHOOK_PATTERN_CHARS, webhookUrlProblem } from "./webhook-delivery.ts";

/** A webhook as it may be shown. */
const shown = ({ webhook_id, session_id, url, event_types, pattern }: WebhookRecord) => ({
  webhook_id,
  session_id,
  url: displayUrl(url),
  event_types,
  pattern,
});

const invalid = (error: string): Refusal => new Refusal(422, error);

/** What a caller wants to register. */
interface Registration {
  url: string;
  eventTypes?: string[];
  pattern?: string;
  secret: string | undefined;
}

/** Read what a caller wants to register. */
function registrationOf({ url, event_types, pattern, secret }: Record<string, unknown>): Registration {
  if (typeof url !== "string" || url === "") {
    throw invalid("url is required");
  }
  const problem = webhookUrlProblem(url);
  if (problem !== undefined) {
    throw invalid(problem);
  }
  const wanted: Omit<Registration, "secret"> = { url };
  if (event_types !== undefined && event_types !== null) {
    if (!Array.isArray(event_types) || !event_types.every((type) => typeof type === "string")) {
      throw invalid("event_types must be a list of strings");
    }
    wanted.eventTypes = event_types;
  }
  if (pattern !== undefined && pattern !== null) {
    if (typeof pattern !== "string" || pattern.length > MAX_WEBHOOK_PATTERN_CHARS) {
      throw invalid(`pattern must be a string <= ${MAX_WEBHOOK_PATTERN_CHARS} chars`);
    }
    if (compileFilter(pattern, MAX_WEBHOOK_PATTERN_CHARS) === undefined) {
      throw invalid("pattern is not a valid regex");
    }
    wanted.pattern = pattern;
  }
  const key = secret || undefined;
  if (key !== undefined && typeof key !== "string") {
    throw invalid("secret must be a string");
  }
  return { ...wanted, secret: key };
}

/** Register a webhook. */
export const createWebhook: SessionHandler = async (asked) => {
  requireChange(asked, "forbidden");
  const { env, state } = asked.session;
  const { url, secret, ...filters } = registrationOf(await readPayload(asked.request));
  const id = crypto.randomUUID().replaceAll("-", "");
  const signing = secret === undefined ? {} : { secret: await encryptSecret(env, secret) };
  // What came of a deletion since the request began would be the only thing to outlive it.
  if (state.deleted) {
    throw new Refusal(404, "not_found");
  }
  state.store.saveWebhook(id, state.workerId, url, { ...filters, ...signing });
  return jsonResponse(
    shown({
      webhook_id: id,
      session_id: state.workerId,
      url,
      event_types: filters.eventTypes ?? null,
      pattern: filters.pattern ?? null,
      secret: null,
    }),
  );
};

/** The session's webhooks. */
export const listWebhooks: SessionHandler = async ({ session: { state } }) =>
  jsonResponse({ webhooks: state.store.loadWebhooks(state.workerId).map(shown) });

/** Take a webhook away. */
export const deleteWebhook: SessionHandler = async (asked) => {
  requireChange(asked, "forbidden");
  const { store, workerId } = asked.session.state;
  const id = asked.params.webhook_id as string;
  if (!store.loadWebhooks(workerId).some(({ webhook_id }) => webhook_id === id)) {
    throw new Refusal(404, "not_found", { webhook_id: id });
  }
  store.deleteWebhook(id);
  return jsonResponse({ ok: true, webhook_id: id });
};
