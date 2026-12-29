//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

/// <summary>Who may connect as a worker, by the bearer token he presents.</summary>
internal static class WorkerBearerAuthentication
{
    private const string SchemePrefix = "Bearer ";

    /// <summary>The token of an <c>Authorization</c> header, or no text.</summary>
    internal static string Presented(string? authorization) =>
        authorization is not null && authorization.StartsWith(SchemePrefix, StringComparison.Ordinal)
            ? authorization[SchemePrefix.Length..].Trim()
            : string.Empty;

    /// <summary>Whether <paramref name="provided"/> is the hub's worker token; never when it has none.</summary>
    internal static bool IsWorkerToken(this TermHub hub, string provided) =>
        !StartupAuth.IsBlank(hub.WorkerToken)
        && CryptographicOperations.FixedTimeEquals(DigestToken(provided), DigestToken(hub.WorkerToken!));

    /// <summary>
    /// Whether whoever presents <paramref name="provided"/> may register a worker. Without a
    /// token anybody who reaches the hub could, and a worker answers for its session, so the
    /// program that builds the hub has to ask for that.
    /// </summary>
    internal static bool AdmitsWorker(this TermHub hub, string provided) =>
        StartupAuth.IsBlank(hub.WorkerToken) ? hub.AllowWorkersWithoutToken : hub.IsWorkerToken(provided);

    internal static byte[] DigestToken(string token) =>
        SHA256.HashData(Encoding.UTF8.GetBytes(token));
}
