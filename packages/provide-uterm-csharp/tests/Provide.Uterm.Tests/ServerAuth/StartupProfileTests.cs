//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Cli;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// Which security and environment settings a server starts with, on which address.
/// Every row was put to Python's config loader and startup checks.
/// </summary>
public sealed class StartupProfileTests
{
    private const string Dev = "[security]\nmode = 'dev'\n";
    private const string FailOpen = "[auth]\nwebhook_idp_on_failure = 'viewer'\n";
    private const string Unsigned = "[auth]\nidentity_provider = 'webhook'\nwebhook_idp_require_signed_response = false\n";
    private const string RefusedDev =
        "security.mode='dev' on a non-loopback bind ('0.0.0.0') strips HSTS/CSP/"
        + "X-Frame-Options, disabling clickjacking/transport/content-injection protection. "
        + "Use security.mode='strict', or set security.dev_mode_acknowledged=true to "
        + "intentionally serve the relaxed header set on a routable host.";

    private const string RefusedFailOpen =
        "environment='production' on a non-loopback bind refuses "
        + "auth.webhook_idp_on_failure='viewer': this fails open to an anonymous "
        + "viewer principal whenever the webhook IdP errors (timeout, HTTP error, "
        + "network down). Use auth.webhook_idp_on_failure='deny', or set "
        + "environment='dev' to intentionally accept the fail-open behaviour.";

    private const string RefusedUnsigned =
        "environment='production' on a non-loopback bind refuses "
        + "auth.identity_provider='webhook' with auth.webhook_idp_require_signed_response=false: "
        + "an unsigned IdP response can be forged in transit to mint any principal. Set "
        + "auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set "
        + "environment='dev' to intentionally accept the unverified-response behaviour.";

    [Theory]
    [InlineData("0.0.0.0", "", Dev, RefusedDev)]
    [InlineData("0.0.0.0", "dev", Dev, RefusedDev)]
    [InlineData(" LocalHost ", "", Dev, null)]
    [InlineData("127.0.0.1", "", Dev, null)]
    [InlineData("0.0.0.0", "", Dev + "dev_mode_acknowledged = true\n", null)]
    [InlineData("0.0.0.0", "", "[security]\nmode = 'strict'\n", null)]
    [InlineData("127.0.0.1", "", "[security]\nmode = 'DEV'\n", "security.mode: Input should be 'strict' or 'dev'")]
    [InlineData("0.0.0.0", "", FailOpen, RefusedFailOpen)]
    [InlineData("0.0.0.0", "production", FailOpen, RefusedFailOpen)]
    [InlineData("0.0.0.0", "dev", FailOpen, null)]
    [InlineData("::1", "", FailOpen, null)]
    [InlineData("0.0.0.0", "", Unsigned, RefusedUnsigned)]
    [InlineData("0.0.0.0", "dev", Unsigned, null)]
    [InlineData("127.0.0.1", "production", Unsigned, null)]
    [InlineData("0.0.0.0", "", "[auth]\nwebhook_idp_require_signed_response = false\n", null)]
    [InlineData("127.0.0.1", "PRODUCTION", "", "environment: Input should be 'dev' or 'production'")]
    [InlineData("127.0.0.1", "staging", "", "environment: Input should be 'dev' or 'production'")]
    public void A_server_starts_or_says_why_not(string host, string environment, string section, string? refusal)
    {
        var secret = new string('k', 40);
        var auth = $"mode = 'jwt'\njwt_public_key_pem = '{secret}'\nworker_bearer_token = '{secret}'\nwebhook_idp_url = 'https://idp.invalid/'\n";
        var path = Path.Combine(Directory.CreateTempSubdirectory("uterm-startup-").FullName, "server.toml");
        File.WriteAllText(path, string.Concat(
            environment.Length == 0 ? "" : $"environment = '{environment}'\n",
            $"[server]\nhost = '{host}'\nport = 0\n",
            section.StartsWith("[auth]\n", StringComparison.Ordinal) ? section : section + "[auth]\n",
            auth));

        Assert.Equal(refusal, Record.Exception(() => ServerFactory.CreateFromConfig(ConfigLoader.Load(path)))?.Message);
        if (refusal is not null)
        {
            using var errors = new StringWriter();
            Assert.Equal(1, Root.Execute(["server", "--config", path, "--once"], TextWriter.Null, errors));
            Assert.Equal($"error: {refusal}{Environment.NewLine}", errors.ToString());
        }
    }
}
