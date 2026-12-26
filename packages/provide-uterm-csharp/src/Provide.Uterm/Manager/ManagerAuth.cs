//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;

namespace Provide.Uterm.Manager;

/// <summary>Operator and scoped worker credentials for manager routes.</summary>
internal static class ManagerAuth
{
    /// <summary>The token a request presents: a bearer, or without one the <c>X-Api-Token</c>; no text for none.</summary>
    internal static string Presented(string? authorization, string? apiToken) =>
        authorization is not null && authorization.StartsWith("Bearer ", StringComparison.Ordinal)
            ? WorkerBearerAuthentication.Presented(authorization)
            : apiToken?.Trim() ?? "";

    /// <summary>Whether <paramref name="presented"/> is the operator's token, in a time that does not tell how much of it is.</summary>
    internal static bool IsOperator(string presented, string token) =>
        CryptographicOperations.FixedTimeEquals(
            WorkerBearerAuthentication.DigestToken(presented), WorkerBearerAuthentication.DigestToken(token));

    internal static string Derive(string secret, string id) =>
        "sha256=" + Convert.ToHexStringLower(HMACSHA256.HashData(Encoding.UTF8.GetBytes(secret), Encoding.UTF8.GetBytes(id)));

    internal static string? ReportingAgent(string? method, string path) =>
        method == "POST" && path.Split('/') is ["", "agent", { Length: > 0 } id, "register" or "status"] ? id : null;

    internal static bool Allows(string presented, string token, string? method, string path, string? fleet, string? secret, bool strict)
    {
        if (IsOperator(presented, token)) return true;
        if (ReportingAgent(method, path) is not { } id) return false;
        return (!string.IsNullOrEmpty(secret) && IsOperator(presented, Derive(secret, id)))
            || (!strict && !string.IsNullOrEmpty(fleet) && IsOperator(presented, fleet));
    }

    /// <summary>The environment variable of the operator's token.</summary>
    internal const string TokenEnvVar = "UTERM_MANAGER_API_TOKEN";

    /// <summary>Lets a manager run without a token on any address.</summary>
    private const string AllowUnauthenticatedEnvVar = "UTERM_MANAGER_ALLOW_UNAUTHENTICATED";

    internal static bool OptedOut(Func<string, string?> getenv) =>
        getenv(AllowUnauthenticatedEnvVar)?.Trim().ToLowerInvariant() is "1" or "true" or "yes";

    /// <summary>
    /// The token to ask for, or null where the manager may do without: on an address only this
    /// machine can reach, or where its operator says so; <paramref name="unprotected"/> is told
    /// which. Anywhere else a manager without a token is not to be started.
    /// </summary>
    internal static string? TokenFor(ManagerConfig config, Func<string, string?> getenv, Action<string> unprotected)
    {
        foreach (var token in new[] { config.AuthToken, getenv(config.AuthTokenEnvVar) })
        {
            if (!string.IsNullOrWhiteSpace(token)) return token.Trim();
        }

        if (OptedOut(getenv))
        {
            unprotected("explicit_opt_out");
            return null;
        }

        // 0.0.0.0 is every address of this machine, so it is not in the list.
        if (config.Host.Trim().ToLowerInvariant() is "127.0.0.1" or "localhost" or "::1")
        {
            unprotected("loopback_bind");
            return null;
        }

        throw new InvalidOperationException(
            $"Manager API token is required when binding to a non-loopback host ({PyText.PyRepr(config.Host)}). "
            + $"Set the {TokenEnvVar} environment variable, bind to 127.0.0.1/localhost/::1, "
            + $"or set {AllowUnauthenticatedEnvVar}=1 to explicitly run unauthenticated.");
    }

    /// <summary><see cref="TokenFor(ManagerConfig, Func{string, string}, Action{string})"/>, with the warning in the log.</summary>
    internal static string? TokenFor(ManagerConfig config, Func<string, string?> getenv) =>
        TokenFor(config, getenv, reason => Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.manager").Warn(
            "api_token_auth_disabled",
            new Dictionary<string, object?>
            {
                ["hint"] = $"Set {TokenEnvVar} to enable", ["reason"] = reason, ["bind_host"] = config.Host,
            }));
}
