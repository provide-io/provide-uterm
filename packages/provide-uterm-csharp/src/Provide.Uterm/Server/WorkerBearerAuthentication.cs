//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

/// <summary>Shared worker/tunnel bearer parsing and constant-time token validation.</summary>
internal static class WorkerBearerAuthentication
{
    private const string SchemePrefix = "Bearer ";

    internal static bool IsAuthorized(string? authorization, string? expectedToken)
    {
        // A program that builds its own hub may leave the gate out, by giving no
        // token at all. A blank one is no token anybody holds.
        if (expectedToken is null) return true;
        if (StartupAuth.IsBlank(expectedToken)) return false;

        var provided = authorization is not null
            && authorization.StartsWith(SchemePrefix, StringComparison.Ordinal)
                ? authorization[SchemePrefix.Length..].Trim()
                : string.Empty;

        return CryptographicOperations.FixedTimeEquals(
            DigestToken(provided),
            DigestToken(expectedToken));
    }

    internal static byte[] DigestToken(string token) =>
        SHA256.HashData(Encoding.UTF8.GetBytes(token));
}
