//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Server;

/// <summary>Bounds work that may never end by itself, such as a DNS lookup.</summary>
internal static class HardTimeout
{
    /// <summary>
    /// The result of <paramref name="work"/>, or a <see cref="TimeoutException"/> once
    /// <paramref name="timeout"/> has passed, even if the work blocks its thread or
    /// ignores its token. It is abandoned then.
    /// </summary>
    public static async Task<T> RunAsync<T>(
        Func<CancellationToken, Task<T>> work, TimeSpan timeout, CancellationToken cancellationToken = default)
    {
        using var expired = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = expired.Token;
        try
        {
            return await Task.Run(() => work(token), CancellationToken.None)
                .WaitAsync(timeout, cancellationToken)
                .ConfigureAwait(false);
        }
        finally
        {
            await expired.CancelAsync().ConfigureAwait(false);
        }
    }
}
