//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// The relaxed settings a server refuses to offer to other machines. Port of
/// Python's <c>server/app/auth.py</c> <c>_validate_security_config</c> and
/// <c>_validate_environment_profile</c>.
/// </summary>
internal static class StartupProfile
{
    internal static void Require(UtermServerConfig config)
    {
        if (config.Environment is not ("dev" or "production"))
        {
            throw new ArgumentException("environment: Input should be 'dev' or 'production'");
        }

        if (config.Security.Mode is not ("strict" or "dev"))
        {
            throw new ArgumentException("security.mode: Input should be 'strict' or 'dev'");
        }

        if (StartupAuth.IsLoopback(config.Server.Host))
        {
            return;
        }

        if (config.Security.Mode == "dev" && !config.Security.DevModeAcknowledged)
        {
            throw new ArgumentException(
                $"security.mode='dev' on a non-loopback bind ({PyText.PyRepr(StartupAuth.Normal(config.Server.Host))}) strips HSTS/CSP/"
                + "X-Frame-Options, disabling clickjacking/transport/content-injection protection. "
                + "Use security.mode='strict', or set security.dev_mode_acknowledged=true to "
                + "intentionally serve the relaxed header set on a routable host.");
        }

        if (config.Environment == "production")
        {
            RefuseForgeableIdentity(config.Auth);
        }
    }

    private static void RefuseForgeableIdentity(AuthConfig auth)
    {
        if (auth.WebhookIdpOnFailure == "viewer")
        {
            throw new ArgumentException(
                "environment='production' on a non-loopback bind refuses "
                + "auth.webhook_idp_on_failure='viewer': this fails open to an anonymous "
                + "viewer principal whenever the webhook IdP errors (timeout, HTTP error, "
                + "network down). Use auth.webhook_idp_on_failure='deny', or set "
                + "environment='dev' to intentionally accept the fail-open behaviour.");
        }

        if (auth.IdentityProvider == "webhook" && !auth.WebhookIdpRequireSignedResponse)
        {
            throw new ArgumentException(
                "environment='production' on a non-loopback bind refuses "
                + "auth.identity_provider='webhook' with auth.webhook_idp_require_signed_response=false: "
                + "an unsigned IdP response can be forged in transit to mint any principal. Set "
                + "auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set "
                + "environment='dev' to intentionally accept the unverified-response behaviour.");
        }
    }
}
