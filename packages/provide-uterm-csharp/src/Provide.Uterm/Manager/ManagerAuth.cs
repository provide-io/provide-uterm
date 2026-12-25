//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using Provide.Uterm.Server;

namespace Provide.Uterm.Manager;

/// <summary>
/// Who may ask the manager for something (Python <c>manager.auth</c>). It knows one token,
/// the operator's: it has no routes for the reports of workers, so none for their tokens.
/// </summary>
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
}
