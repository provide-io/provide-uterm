//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using Provide.Uterm.Cli;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// Which auth settings a server starts with, for one built from its config and for
/// <c>uterm server</c>. What each row is told is what Python's
/// <c>_validate_auth_config</c> says of the same file.
/// </summary>
public sealed class StartupAuthTests
{
    private const string DevTokenPublic =
        "auth.mode='dev_token' is only permitted when server.host is a loopback address (127.0.0.1, localhost, or ::1). ";

    private const string Confusion =
        "auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric algorithms or an asymmetric verification key (PEM public key / JWKS URL). Accepting both enables JWT algorithm-confusion forgery — use only HMAC or only asymmetric algorithms.";

    private const string Removed =
        "AUTH_MODE=dev and 'none' have been removed for security reasons. Use 'dev_token' for local development or 'jwt' for production.";

    private const string Unacknowledged =
        "auth.mode='header' requires auth.header_mode_acknowledged=true. This mode trusts X-Principal/X-Role from all callers — only safe behind a reverse proxy.";

    private const string AnyProxy =
        "auth.mode='header' on a non-loopback bind ('0.0.0.0') requires auth.trusted_proxy_ips to be set to the source IP(s) of the trusted reverse proxy/load balancer.  Without an IP allowlist, any caller that can reach the listener can claim any role via X-Uterm-Role.";

    private const string NoWorkerToken =
        "auth.worker_bearer_token is required when auth.mode=";

    private const string PlaceholderWorkerToken =
        "auth.worker_bearer_token uses a known placeholder value when auth.mode='jwt'. Set a high-entropy runtime token.";

    private const string ShortWorkerToken =
        "auth.worker_bearer_token is shorter than 32 characters";

    private const string PlaceholderKey =
        "auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. Set a real JWT public key or HS256 shared secret.";

    private const string ShortSecret =
        "auth.jwt_public_key_pem is an HMAC shared secret shorter than 32 characters. RFC 8725 §3.5 requires HS256 keys ≥256 bits — use a longer secret or switch to an asymmetric algorithm (RS256/ES256).";

    private const string NoAlgorithms =
        "auth.jwt_algorithms must not be empty when auth.mode='jwt'";

    private const string AlgorithmNone =
        "'none' is not permitted in auth.jwt_algorithms";

    private const string NoKey =
        "configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'";

    private const string PlaceholderIdpSecret =
        "auth.webhook_idp_secret uses a known placeholder value. Set a high-entropy runtime secret.";

    private const string ShortIdpSecret =
        "auth.webhook_idp_secret is shorter than 32 characters when auth.identity_provider='webhook' on a non-loopback host. Use at least 32 chars of high-entropy material (e.g. `python -c 'import secrets; print(secrets.token_urlsafe(32))'`).";

    private const string Worker = "worker_bearer_token = 'wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww'"; // pragma: allowlist secret
    private const string Secret = "jwt_public_key_pem = 'kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk'"; // pragma: allowlist secret

    private static readonly string PublicKey =
        $"jwt_public_key_pem = \"\"\"\n{ECDsa.Create(ECCurve.NamedCurves.nistP256).ExportSubjectPublicKeyInfoPem()}\n\"\"\"";

    public static readonly TheoryData<string, string, string, string?> Rows = new()
    {
        { "dev_token on loopback", "127.0.0.1", "mode='dev_token'", null },
        { "dev_token on ::1", "::1", "mode='dev_token'", null },
        { "dev_token on LOCALHOST", " LocalHost ", "mode=' Dev_Token '", null },
        { "dev_token on 127.0.0.2", "127.0.0.2", "mode='dev_token'", DevTokenPublic },
        { "dev_token public", "0.0.0.0", "mode='dev_token'", DevTokenPublic },
        { "dev_token beside a jwks", "127.0.0.1", "mode='dev_token'\njwt_jwks_url='https://idp.invalid/jwks'", Confusion },
        { "dev", "127.0.0.1", "mode='dev'\n" + Worker, Removed },
        { "none", "127.0.0.1", "mode=' NONE '\n" + Worker, Removed },
        { "header unacknowledged", "127.0.0.1", "mode='header'\n" + Worker, Unacknowledged },
        { "header", "127.0.0.1", "mode='header'\nheader_mode_acknowledged=true\n" + Worker, null },
        { "header public", "0.0.0.0", "mode=' Header '\nheader_mode_acknowledged=true\n" + Worker, AnyProxy },
        { "header public behind a proxy", "0.0.0.0", "mode='header'\nheader_mode_acknowledged=true\ntrusted_proxy_ips=['10.0.0.1']\n" + Worker, null },
        { "header no worker token", "127.0.0.1", "mode='header'\nheader_mode_acknowledged=true", NoWorkerToken },
        { "unknown mode", "127.0.0.1", "mode='basic'\n" + Worker, null },
        { "no worker token", "127.0.0.1", "mode='jwt'\n" + Secret, NoWorkerToken },
        { "empty worker token", "127.0.0.1", "mode='jwt'\nworker_bearer_token=''\n" + Secret, NoWorkerToken },  // pragma: allowlist secret
        { "placeholder worker token on loopback", "127.0.0.1", "mode='jwt'\nworker_bearer_token='secret'\n" + Secret, null },  // pragma: allowlist secret
        { "placeholder worker token", "0.0.0.0", "mode='jwt'\nworker_bearer_token=' Worker-Token '\n" + Secret, PlaceholderWorkerToken },  // pragma: allowlist secret
        { "placeholder inside a worker token", "0.0.0.0", "mode='jwt'\nworker_bearer_token='please-CHANGE-ME-before-this-goes-live'\n" + Secret, PlaceholderWorkerToken },  // pragma: allowlist secret
        { "short worker token", "0.0.0.0", "mode='jwt'\nworker_bearer_token='wwwwwwwwwwwwwwwwwwwwwwwwwwwwwww'\n" + Secret, ShortWorkerToken },  // pragma: allowlist secret
        { "short worker token, 31 wide characters", "0.0.0.0", "mode='jwt'\nworker_bearer_token='🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑🔑'\n" + Secret, ShortWorkerToken },  // pragma: allowlist secret
        { "short worker token, header mode", "0.0.0.0", "mode='header'\nheader_mode_acknowledged=true\ntrusted_proxy_ips=['10.0.0.1']\nworker_bearer_token='wwwwwwwwwwwwwwwwwwwwwwwwwwwwwww'", ShortWorkerToken },  // pragma: allowlist secret
        { "short worker token, production asked for", "127.0.0.1", "mode='jwt'\nrequire_jwt_in_production=true\nworker_bearer_token='wwwwwwwwwwwwwwwwwwwwwwwwwwwwwww'\n" + Secret, ShortWorkerToken },  // pragma: allowlist secret
        { "placeholder secret", "0.0.0.0", "mode='jwt'\n" + Worker + "\njwt_public_key_pem='jwt-secret-key'", PlaceholderKey },  // pragma: allowlist secret
        { "placeholder key, header mode", "0.0.0.0", "mode='header'\nheader_mode_acknowledged=true\ntrusted_proxy_ips=['10.0.0.1']\n" + Worker + "\njwt_public_key_pem='secret'", null },  // pragma: allowlist secret
        { "short secret", "0.0.0.0", "mode='jwt'\n" + Worker + "\njwt_public_key_pem='kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk '", ShortSecret },  // pragma: allowlist secret
        { "short secret on loopback", "127.0.0.1", "mode='jwt'\n" + Worker + "\njwt_public_key_pem='kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk'", null },  // pragma: allowlist secret
        { "short secret, no HMAC", "0.0.0.0", "mode='jwt'\njwt_algorithms=['RS256']\n" + Worker + "\njwt_public_key_pem='kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk'", null },  // pragma: allowlist secret
        { "short secret, lower case", "0.0.0.0", "mode='jwt'\njwt_algorithms=[' hs512 ']\n" + Worker + "\njwt_public_key_pem='kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk'", ShortSecret },  // pragma: allowlist secret
        { "secret", "0.0.0.0", "mode='jwt'\n" + Worker + "\n" + Secret, null },
        { "public key", "0.0.0.0", "mode='jwt'\njwt_algorithms=['ES256']\n" + Worker + "\n" + PublicKey, null },
        { "public key and HMAC", "0.0.0.0", "mode='jwt'\n" + Worker + "\n" + PublicKey, Confusion },
        { "jwks", "0.0.0.0", "mode='jwt'\njwt_algorithms=['RS256']\n" + Worker + "\njwt_jwks_url='https://idp.invalid/jwks'", null },
        { "no algorithms", "127.0.0.1", "mode='jwt'\njwt_algorithms=[]\n" + Worker + "\n" + Secret, NoAlgorithms },
        { "algorithm none", "127.0.0.1", "mode='jwt'\njwt_algorithms=['HS256',' None ']\n" + Worker + "\n" + Secret, AlgorithmNone },
        { "no key", "127.0.0.1", "mode='jwt'\n" + Worker, NoKey },
        { "placeholder IdP secret", "0.0.0.0", "mode='jwt'\nidentity_provider='webhook'\nwebhook_idp_url='https://idp.invalid/'\nwebhook_idp_secret='changeme'\n" + Worker + "\n" + Secret, PlaceholderIdpSecret },  // pragma: allowlist secret
        { "short IdP secret", "0.0.0.0", "mode='jwt'\nidentity_provider='webhook'\nwebhook_idp_url='https://idp.invalid/'\nwebhook_idp_secret='iiiiiiiiiiiiiiiiiiiiiiiiiiiiiii'\n" + Worker + "\n" + Secret, ShortIdpSecret },  // pragma: allowlist secret
        { "short IdP secret, local identities", "0.0.0.0", "mode='jwt'\nwebhook_idp_secret='iiiiiiiiiiiiiiiiiiiiiiiiiiiiiii'\n" + Worker + "\n" + Secret, null },  // pragma: allowlist secret
        { "IdP secret", "0.0.0.0", "mode='jwt'\nidentity_provider='webhook'\nwebhook_idp_url='https://idp.invalid/'\nwebhook_idp_secret='iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii'\n" + Worker + "\n" + Secret, null },  // pragma: allowlist secret
    };

    private static string Config(string host, string auth)
    {
        var path = Path.Combine(Directory.CreateTempSubdirectory("uterm-startup-").FullName, "server.toml");
        File.WriteAllText(path, $"[server]\nhost = '{host}'\nport = 0\n[auth]\n{auth}\n");
        return path;
    }

    [Theory]
    [MemberData(nameof(Rows))]
    public void A_server_built_from_its_config_starts_or_says_why_not(string name, string host, string auth, string? refusal)
    {
        _ = name;
        var refused = Record.Exception(() => ServerFactory.CreateFromConfig(ConfigLoader.Load(Config(host, auth))));
        Assert.StartsWith(refusal ?? "started", refused?.Message ?? "started", StringComparison.Ordinal);
    }

    [Theory]
    [MemberData(nameof(Rows))]
    public void The_server_command_starts_or_says_why_not(string name, string host, string auth, string? refusal)
    {
        if (refusal is null && host == "0.0.0.0")
        {
            return; // it would listen on every interface of this machine
        }

        _ = name;
        using var said = new StringWriter();
        using var errors = new StringWriter();
        var code = Root.Execute(["server", "--config", Config(host, auth), "--once"], said, errors);
        Assert.Equal(refusal is null ? 0 : 1, code);
        Assert.StartsWith(refusal is null ? "" : "error: " + refusal, errors.ToString(), StringComparison.Ordinal);
        Assert.Equal(refusal is null, said.ToString().Contains("listening", StringComparison.Ordinal));
    }

    /// <summary>The command's own host counts, not the file's.</summary>
    [Fact]
    public void The_server_command_judges_the_host_it_is_given()
    {
        using var errors = new StringWriter();
        Assert.Equal(1, Root.Execute(["server", "--host", "0.0.0.0", "--once"], TextWriter.Null, errors));
        Assert.StartsWith("error: " + DevTokenPublic, errors.ToString(), StringComparison.Ordinal);
    }
}
