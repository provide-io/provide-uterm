// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The providers a configuration asks for.

use std::sync::Arc;

use super::apikeys::ApiKeyStore;
use super::authorization::AuthorizationService;
use super::egress::{CachingResolver, SystemResolver};
use super::local::LocalIdentityProvider;
use super::principal::{AuditHook, IdentityProvider};
use super::route::Egress;
use super::webhook_authz::{WebhookAuthorizationProvider, WebhookAuthzOptions};
use super::webhook_behavior::WebhookBehavioralAuditGate;
use super::webhook_idp::{WebhookIdentityProvider, WebhookIdpOptions};
use super::webhook_policy::WebhookPolicyGate;
use super::webhook_telemetry::WebhookTelemetrySink;
use crate::hub::SharedClock;
use crate::pycompat::strip;
use crate::serverconfig::{self, EgressProxy, SecurityConfig, UtermServerConfig};

/// The way to the webhooks the operator configured. They are asked at every
/// step, so what the system's resolver finds is remembered for a while.
pub(crate) fn operator_egress(config: &SecurityConfig, clock: &SharedClock) -> Egress {
    webhook_egress(config.egress_proxy_url.clone(), clock)
}

/// The same for whoever is configured in another way.
pub(crate) fn webhook_egress(proxy: Option<EgressProxy>, clock: &SharedClock) -> Egress {
    let system = Arc::new(SystemResolver);
    let resolver = Arc::new(CachingResolver::new(system, Arc::clone(clock)));
    Egress::new(resolver, proxy)
}

/// The identity provider of a configuration that
/// [`validate_startup`](super::validate_startup) has accepted.
///
/// A webhook gets the headers and cookies that carry credentials, plus those
/// the configuration adds. Without a URL it cannot be asked, and
/// nobody gets in.
#[must_use]
pub fn identity_provider_from_config(
    config: &UtermServerConfig,
    api_keys: Option<Arc<ApiKeyStore>>,
    clock: SharedClock,
    audit: Option<AuditHook>,
) -> Arc<dyn IdentityProvider> {
    let auth = &config.auth;
    if auth.identity_provider != serverconfig::IdentityProvider::Webhook {
        let egress = operator_egress(&config.security, &clock);
        let local = LocalIdentityProvider::new(auth.clone(), api_keys, egress, clock, audit);
        return Arc::new(local);
    }
    let headers = [
        "authorization",
        "x-api-key",
        &auth.principal_header,
        &auth.role_header,
    ];
    let extra = auth.webhook_idp_forward_headers.iter().map(String::as_str);
    let cookies = [
        &auth.token_cookie,
        &auth.principal_cookie,
        &auth.role_cookie,
    ];
    let options = WebhookIdpOptions {
        url: auth.webhook_idp_url.clone().unwrap_or_default(),
        secret: auth.webhook_idp_secret.clone(),
        timeout_s: auth.webhook_idp_timeout_s,
        require_signed_response: auth.webhook_idp_require_signed_response,
        require_response_nonce: auth.webhook_idp_require_response_nonce,
        forward_headers: headers
            .into_iter()
            .chain(extra)
            .map(str::to_lowercase)
            .collect(),
        forward_cookies: cookies
            .into_iter()
            .chain(&auth.webhook_idp_forward_cookies)
            .cloned()
            .collect(),
    };
    let egress = operator_egress(&config.security, &clock);
    Arc::new(WebhookIdentityProvider::new(options, egress, clock, audit))
}

/// The policy that judges input and fan-out commands, if the configuration
/// names one.
pub(crate) fn policy_gate_from_config(
    config: &UtermServerConfig,
    clock: &SharedClock,
) -> Option<Arc<WebhookPolicyGate>> {
    let governance = &config.governance;
    // A blank address is no policy that allows everything: it is one that never
    // answers.
    let url = governance.policy_webhook_url.as_ref();
    let url = url.filter(|url| !url.is_empty())?;
    Some(Arc::new(WebhookPolicyGate::new(
        url,
        governance.policy_webhook_secret.clone(),
        governance.policy_webhook_timeout_s,
        operator_egress(&config.security, clock),
        Arc::clone(clock),
    )))
}

/// Output rules are independent of input and fan-out policy.
pub(crate) fn output_gate_from_config(
    config: &UtermServerConfig,
    clock: &SharedClock,
) -> Option<Arc<dyn crate::hub::OutputPolicyGate>> {
    use serverconfig::OutputPolicy;

    let g = &config.governance;
    match g.output_policy {
        OutputPolicy::Off => None,
        OutputPolicy::Default => Some(Arc::new(crate::hub::DefaultRulesOutputPolicyGate)),
        OutputPolicy::Webhook => Some(Arc::new(WebhookPolicyGate::new(
            g.output_policy_webhook_url.as_deref().unwrap_or_default(),
            g.output_policy_webhook_secret.clone(),
            g.output_policy_webhook_timeout_s,
            operator_egress(&config.security, clock),
            Arc::clone(clock),
        ))),
    }
}

/// The audit of how browsers type, if the configuration names a service for it.
pub(crate) fn behavioral_gate_from_config(
    config: &UtermServerConfig,
    clock: &SharedClock,
) -> Option<Arc<WebhookBehavioralAuditGate>> {
    let governance = &config.governance;
    let url = governance.behavioral_audit_url.as_ref();
    // As for the policy, a blank address never answers.
    let url = url.filter(|url| !url.is_empty())?;
    Some(Arc::new(WebhookBehavioralAuditGate::new(
        url,
        governance.behavioral_audit_secret.clone(),
        governance.behavioral_fail_open,
        operator_egress(&config.security, clock),
        Arc::clone(clock),
    )))
}

/// Where lifecycle events go, if the configuration names a service for them.
pub(crate) fn telemetry_sink_from_config(
    config: &UtermServerConfig,
    clock: &SharedClock,
) -> Option<Arc<WebhookTelemetrySink>> {
    let governance = &config.governance;
    let url = governance.telemetry_webhook_url.as_ref();
    let url = url.filter(|url| !url.is_empty())?;
    Some(Arc::new(WebhookTelemetrySink::new(
        url,
        governance.telemetry_webhook_secret.clone(),
        governance.telemetry_webhook_timeout_s,
        operator_egress(&config.security, clock),
        Arc::clone(clock),
    )))
}

/// The authorization of a configuration: by webhook if it names one, else by
/// the built-in rules.
#[must_use]
pub fn authorization_service_from_config(
    config: &UtermServerConfig,
    clock: SharedClock,
) -> AuthorizationService {
    let governance = &config.governance;
    let url = governance.authz_webhook_url.as_ref();
    let Some(url) = url.filter(|url| !strip(url).is_empty()) else {
        return AuthorizationService::default();
    };
    let options = WebhookAuthzOptions {
        secret: governance.authz_webhook_secret.clone(),
        timeout_s: governance.authz_webhook_timeout_s,
        ..WebhookAuthzOptions::new(url)
    };
    let egress = operator_egress(&config.security, &clock);
    AuthorizationService::new(Arc::new(WebhookAuthorizationProvider::new(
        options, egress, clock,
    )))
}
