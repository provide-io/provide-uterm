//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Asks an external service whether each browser types like a person.
 *
 * Port of `WebhookBehavioralAuditGate` and `run_behavioral_audit_loop` of
 * `provide.uterm.server.bridge.hub`. A browser the service denies is
 * disconnected.
 */

import { diagnosticCode } from "../telemetry/error-code.ts";
import { every } from "./background.ts";
import { inputContext } from "./browser-input.ts";
import type { AppServices, ServerFeature } from "./feature.ts";
import { DENY, decisionIn } from "./policy-webhook.ts";
import { answerTo, governanceWebhook, NoAnswerError, type WebhookEndpoint } from "./webhook-question.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

/** How long the service has to answer. The configuration has no say in it. */
const TIMEOUT_S = 2;

/** The settings of the audit. */
interface AuditSettings {
  behavioral_audit_interval_s: number;
  behavioral_max_cps: number | null;
  behavioral_min_jitter: number | null;
  behavioral_fail_open: boolean;
}

/** What the service said, or nothing to say that a browser may stay. */
interface Denial {
  reason: string | null;
}

/** Ask about one browser. */
async function denialOf(
  { hub }: AppServices,
  service: WebhookEndpoint,
  settings: AuditSettings,
  workerId: string,
  peer: BrowserPeer,
): Promise<Denial | undefined> {
  const context = inputContext(hub, workerId, peer.principal);
  const { workerId: worker_id, metadata } = context;
  try {
    const answer = await answerTo(service, {
      worker_id,
      client_id: context.clientId,
      tenant_id: context.tenantId,
      session_tenant_id: context.sessionTenantId,
      heuristics: { ...hub.keystrokes.heuristics(peer), timestamp: hub.wallNow() },
      thresholds: { max_cps: settings.behavioral_max_cps, min_jitter: settings.behavioral_min_jitter },
      metadata,
    });
    // The short form that the input policy may answer with is no answer here.
    const decision = "action" in answer ? decisionIn(answer) : DENY;
    if (decision === DENY) {
      throw new NoAnswerError("the answer holds no decision");
    }
    return decision.action === "deny" ? { reason: (answer.reason ?? null) as string | null } : undefined;
  } catch (error) {
    const { isForged } = error as NoAnswerError;
    hub.logger.warn({ worker_id, error: diagnosticCode(error) }, "behavioral_audit_webhook_failed");
    // Failing open is for a service that could not answer. An answer it did
    // not sign is somebody else's.
    return settings.behavioral_fail_open && !isForged ? undefined : { reason: null };
  }
}

/** Audit every browser there is, one after the other. */
async function auditAll(
  app: AppServices,
  service: WebhookEndpoint,
  settings: AuditSettings,
  stopped: AbortSignal,
): Promise<void> {
  const { hub } = app;
  const browsers = hub.registry
    .items()
    .flatMap(([workerId, state]) =>
      [...state.browsers.keys()].map((peer) => ({ workerId, peer: peer as BrowserPeer })),
    );
  for (const { workerId, peer } of browsers) {
    const denial = await denialOf(app, service, settings, workerId, peer);
    if (stopped.aborted) {
      return;
    }
    if (denial !== undefined) {
      hub.logger.warn({ worker_id: workerId }, "behavioral_audit_denied");
      peer.close(1008, denial.reason || "Behavioral anomaly");
    }
  }
}

export const BEHAVIORAL_AUDIT: ServerFeature = {
  services: [
    (app) => {
      const service = governanceWebhook(app, "behavioral_audit", TIMEOUT_S);
      if (service === undefined) {
        return async () => {};
      }
      const settings = app.config.governance as unknown as AuditSettings;
      const seconds = Math.max(1, settings.behavioral_audit_interval_s);
      return every("behavioral_audit", seconds, (_app, signal) =>
        auditAll(app, { ...service, signal }, settings, signal),
      )(app);
    },
  ],
};
